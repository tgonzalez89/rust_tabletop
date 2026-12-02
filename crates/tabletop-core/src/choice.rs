//! Building an action one choice at a time.
//!
//! Some actions are made of several decisions ("play this card, give that card, to this
//! player"). Listing every combination as a flat list of [`LegalActions`] grows quickly, and
//! is hard to present. An [`ActionTree`] offers the choices one level at a time instead: the
//! front end shows [`ActionTree::options`] for the steps chosen so far, and once a
//! [`Choice::Done`] is picked it submits the complete action. The engine still receives (and
//! validates) one whole action, so going back a step is free and needs no rules support.
//!
//! Games that only have [`LegalActions`] can be used through [`Flat`], a one-level tree, so
//! front ends can always work with trees.

use std::fmt::Debug;

use crate::LegalActions;

/// One option at the current level of an [`ActionTree`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice<S, A> {
    /// Choosing `S` leads to further options.
    More(S),
    /// Choosing `S` completes the action `A`.
    Done(S, A),
}

impl<S, A> Choice<S, A> {
    /// The step to show for this option.
    pub const fn step(&self) -> &S {
        match self {
            Self::More(step) | Self::Done(step, _) => step,
        }
    }
}

/// Offers a seat's legal actions as a tree of choices. Implemented by views.
pub trait ActionTree {
    /// The game's action type.
    type Action: Clone;
    /// One decision on the way to an action (shown to the player).
    type Step: Clone + PartialEq + Debug;

    /// The options after the steps in `path` (the empty path is the first level). Returns an
    /// empty list if the seat may not act, or `path` does not lead anywhere.
    fn options(&self, path: &[Self::Step]) -> Vec<Choice<Self::Step, Self::Action>>;
}

/// Every complete action reachable in `tree`, depth first. Useful for tests and simple AIs;
/// for wide trees prefer walking [`ActionTree::options`].
pub fn all_actions<T: ActionTree>(tree: &T) -> Vec<T::Action> {
    fn walk<T: ActionTree>(tree: &T, path: &mut Vec<T::Step>, out: &mut Vec<T::Action>) {
        for choice in tree.options(path) {
            match choice {
                Choice::Done(_, action) => out.push(action),
                Choice::More(step) => {
                    path.push(step);
                    walk(tree, path, out);
                    path.pop();
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(tree, &mut Vec::new(), &mut out);
    out
}

/// A one-level tree over a view's [`LegalActions`]: each legal action is a step that
/// completes itself.
#[derive(Debug, Clone, Copy)]
pub struct Flat<'a, V>(pub &'a V);

impl<V> ActionTree for Flat<'_, V>
where
    V: LegalActions,
    V::Action: Clone + PartialEq + Debug,
{
    type Action = V::Action;
    type Step = V::Action;

    fn options(&self, path: &[V::Action]) -> Vec<Choice<V::Action, V::Action>> {
        if !path.is_empty() {
            return Vec::new();
        }
        self.0
            .legal_actions()
            .into_iter()
            .map(|action| Choice::Done(action.clone(), action))
            .collect()
    }
}

/// Where a player is while building an action: the steps chosen so far. Front ends keep one
/// per decision and reset it when the state changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoicePath<S> {
    steps: Vec<S>,
}

impl<S> Default for ChoicePath<S> {
    fn default() -> Self {
        Self { steps: Vec::new() }
    }
}

impl<S: Clone + PartialEq + Debug> ChoicePath<S> {
    /// At the first level.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The steps chosen so far.
    #[must_use]
    pub fn steps(&self) -> &[S] {
        &self.steps
    }

    /// The options at the current level.
    pub fn options<T: ActionTree<Step = S>>(&self, tree: &T) -> Vec<Choice<S, T::Action>> {
        tree.options(&self.steps)
    }

    /// Pick option `index` of the current level: returns the action if it is complete,
    /// otherwise moves one level down. Returns `None` (and stays put) for a bad index.
    pub fn pick<T: ActionTree<Step = S>>(
        &mut self,
        tree: &T,
        index: usize,
    ) -> Option<Picked<T::Action>> {
        match tree.options(&self.steps).into_iter().nth(index)? {
            Choice::Done(_, action) => {
                self.steps.clear();
                Some(Picked::Action(action))
            }
            Choice::More(step) => {
                self.steps.push(step);
                Some(Picked::Deeper)
            }
        }
    }

    /// Go back one level. Returns `false` if already at the first level.
    pub fn back(&mut self) -> bool {
        self.steps.pop().is_some()
    }

    /// Back to the first level.
    pub fn reset(&mut self) {
        self.steps.clear();
    }
}

/// The result of [`ChoicePath::pick`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Picked<A> {
    /// The action is complete: submit it.
    Action(A),
    /// More choices follow.
    Deeper,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A toy tree: pick a letter, then a digit.
    struct Toy;

    impl ActionTree for Toy {
        type Action = (char, u8);
        type Step = String;

        fn options(&self, path: &[String]) -> Vec<Choice<String, (char, u8)>> {
            match path {
                [] => vec![Choice::More("a".to_owned()), Choice::More("b".to_owned())],
                [letter] => {
                    let c = letter.chars().next().unwrap_or('?');
                    (1..=2)
                        .map(|d| Choice::Done(d.to_string(), (c, d)))
                        .collect()
                }
                _ => Vec::new(),
            }
        }
    }

    struct Moves(Vec<u8>);

    impl LegalActions for Moves {
        type Action = u8;
        fn legal_actions(&self) -> Vec<u8> {
            self.0.clone()
        }
    }

    #[test]
    fn paths_walk_down_and_back() {
        let mut path = ChoicePath::new();
        assert_eq!(path.pick(&Toy, 1), Some(Picked::Deeper));
        assert_eq!(path.steps(), ["b".to_owned()]);
        assert!(path.back());
        assert!(!path.back());
        assert_eq!(path.pick(&Toy, 5), None, "bad index stays put");
        path.pick(&Toy, 0);
        assert_eq!(path.pick(&Toy, 1), Some(Picked::Action(('a', 2))));
        assert_eq!(
            path.steps(),
            [] as [String; 0],
            "completing resets the path"
        );
    }

    #[test]
    fn all_actions_enumerates_the_leaves() {
        assert_eq!(
            all_actions(&Toy),
            vec![('a', 1), ('a', 2), ('b', 1), ('b', 2)]
        );
        assert_eq!(all_actions(&Flat(&Moves(vec![3, 4]))), vec![3, 4]);
    }
}
