//! A small, front-end-agnostic menu model for tabletop games.
//!
//! A [`MenuSpec`] describes the screens: it owns the values being edited and builds each
//! screen's items from them on demand, so there is a single source of truth. [`Menu`] tracks
//! navigation and applies [`MenuInput`]s. Front ends only draw [`Menu::items`] and translate
//! key presses or clicks into inputs.
//!

pub mod cli;
pub mod text;

use std::fmt::Debug;

/// Describes a set of screens and owns the values they edit.
pub trait MenuSpec {
    /// Identifies a screen.
    type Screen: Copy + PartialEq + Debug;
    /// Identifies an editable value.
    type Field: Copy + Debug;
    /// What selecting an action item produces (start a game, quit, ...).
    type Action: Clone + Debug;

    /// The screen's heading.
    fn title(&self, screen: Self::Screen) -> String;

    /// The screen's items, built from the current values.
    fn items(&self, screen: Self::Screen) -> Vec<MenuItem<Self>>;

    /// Select option `option` of a choice field (always in range).
    fn choose(&mut self, field: Self::Field, option: usize);

    /// Check a text field's value without storing it.
    ///
    /// # Errors
    ///
    /// Returns a message for the user if the value is not acceptable.
    fn check_text(&self, field: Self::Field, value: &str) -> Result<(), String>;

    /// Store a text field's new value. An invalid value is rejected and the previous value
    /// is kept.
    ///
    /// # Errors
    ///
    /// Returns a message for the user (mentioning the value that was kept) if the value is
    /// not acceptable.
    fn set_text(&mut self, field: Self::Field, value: &str) -> Result<(), String>;
}

/// One line of a screen.
#[derive(Debug, Clone)]
pub struct MenuItem<M: MenuSpec + ?Sized> {
    /// Text shown for the item.
    pub label: String,
    /// What the item does.
    pub kind: ItemKind<M>,
}

impl<M: MenuSpec + ?Sized> MenuItem<M> {
    /// An item.
    pub fn new(label: impl Into<String>, kind: ItemKind<M>) -> Self {
        Self {
            label: label.into(),
            kind,
        }
    }
}

/// What a menu item does.
#[derive(Debug, Clone)]
pub enum ItemKind<M: MenuSpec + ?Sized> {
    /// Pick one of several options.
    Choice {
        /// The value being edited.
        field: M::Field,
        /// Option labels.
        options: Vec<String>,
        /// Index of the current option.
        selected: usize,
    },
    /// Free text.
    Text {
        /// The value being edited.
        field: M::Field,
        /// The current (always valid) value.
        value: String,
    },
    /// Open another screen.
    Open(M::Screen),
    /// Return to the previous screen.
    Back,
    /// Return to the first screen.
    Home,
    /// Hand an action to the front end.
    Action(M::Action),
}

/// Something the user did in a menu. Item indices refer to [`Menu::items`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuInput {
    /// Click or select an item: cycles a choice, follows a link, triggers an action.
    Activate(usize),
    /// Pick a specific option of a choice item.
    Choose {
        /// The item.
        item: usize,
        /// The option.
        option: usize,
    },
    /// Replace a text item's value (rejected, with a message, if invalid).
    SetText {
        /// The item.
        item: usize,
        /// The new text.
        value: String,
    },
    /// Go back one screen (does nothing on the first screen).
    Back,
}

/// Navigation state for a [`MenuSpec`].
#[derive(Debug)]
pub struct Menu<M: MenuSpec> {
    spec: M,
    home: M::Screen,
    stack: Vec<M::Screen>,
    message: Option<String>,
    revision: u64,
}

impl<M: MenuSpec> Menu<M> {
    /// A menu showing `home`.
    pub fn new(spec: M, home: M::Screen) -> Self {
        Self {
            spec,
            home,
            stack: vec![home],
            message: None,
            revision: 0,
        }
    }

    /// The values being edited.
    pub const fn spec(&self) -> &M {
        &self.spec
    }

    /// Mutable access to the values. Bumps the revision so front ends redraw.
    pub fn spec_mut(&mut self) -> &mut M {
        self.revision += 1;
        &mut self.spec
    }

    /// The screen being shown.
    pub fn screen(&self) -> M::Screen {
        self.stack.last().copied().unwrap_or(self.home)
    }

    /// The current screen's heading.
    pub fn title(&self) -> String {
        self.spec.title(self.screen())
    }

    /// The current screen's items.
    pub fn items(&self) -> Vec<MenuItem<M>> {
        self.spec.items(self.screen())
    }

    /// Whether [`MenuInput::Back`] would go anywhere.
    pub const fn can_go_back(&self) -> bool {
        self.stack.len() > 1
    }

    /// The last error or notice, if any.
    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    /// Show a notice (or clear it with `None`).
    pub fn set_message(&mut self, message: Option<String>) {
        self.message = message;
        self.revision += 1;
    }

    /// Increases whenever the screen or its items change. Accepted text edits do not count
    /// (the text box already shows the value), so a front end can redraw on every change
    /// without disturbing a text box that is being typed into.
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Check a value for the text item `item` without storing it (for front ends that validate
    /// while the user types).
    ///
    /// # Errors
    ///
    /// Returns the message the item would show, or a note that the item is not a text item.
    pub fn check_text(&self, item: usize, value: &str) -> Result<(), String> {
        match self.items().into_iter().nth(item).map(|i| i.kind) {
            Some(ItemKind::Text { field, .. }) => self.spec.check_text(field, value),
            _ => Err("not a text item".to_owned()),
        }
    }

    /// Replace the navigation history with a single screen.
    pub fn show(&mut self, screen: M::Screen) {
        self.stack = vec![screen];
        self.message = None;
        self.revision += 1;
    }

    /// Apply an input. Returns the action if an action item was selected.
    pub fn handle(&mut self, input: MenuInput) -> Option<M::Action> {
        let items = self.items();
        match input {
            MenuInput::Activate(index) => {
                let item = items.into_iter().nth(index)?;
                self.activate(item.kind)
            }
            MenuInput::Choose { item, option } => {
                if let Some(ItemKind::Choice { field, options, .. }) =
                    items.into_iter().nth(item).map(|i| i.kind)
                    && option < options.len()
                {
                    self.spec.choose(field, option);
                    self.message = None;
                    self.revision += 1;
                }
                None
            }
            MenuInput::SetText { item, value } => {
                if let Some(ItemKind::Text { field, .. }) =
                    items.into_iter().nth(item).map(|i| i.kind)
                {
                    self.message = self.spec.set_text(field, &value).err();
                    // A rejected value restores the previous one, so the screen must redraw.
                    // An accepted one already matches what was typed: no redraw, so a text
                    // box being typed into keeps its focus.
                    if self.message.is_some() {
                        self.revision += 1;
                    }
                }
                None
            }
            MenuInput::Back => {
                self.back();
                None
            }
        }
    }

    fn activate(&mut self, kind: ItemKind<M>) -> Option<M::Action> {
        match kind {
            ItemKind::Choice {
                field,
                options,
                selected,
            } => {
                if !options.is_empty() {
                    self.spec.choose(field, (selected + 1) % options.len());
                }
            }
            // Text is edited with `SetText`; activating it does nothing.
            ItemKind::Text { .. } => return None,
            ItemKind::Open(screen) => self.stack.push(screen),
            ItemKind::Back => {
                self.back();
                return None;
            }
            ItemKind::Home => self.stack = vec![self.home],
            ItemKind::Action(action) => return Some(action),
        }
        self.message = None;
        self.revision += 1;
        None
    }

    fn back(&mut self) {
        if self.stack.len() > 1 {
            self.stack.pop();
            self.message = None;
            self.revision += 1;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Screen {
        Home,
        Options,
        Deep,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Field {
        Mode,
        Name,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) enum Act {
        Start,
    }

    /// Home: Start, Options. Options: Mode (3 options), Name (1-8 characters), Deep, Back.
    /// Deep: Home.
    #[derive(Debug, Default)]
    pub(crate) struct Spec {
        pub(crate) mode: usize,
        pub(crate) name: String,
    }

    pub(crate) const MODES: [&str; 3] = ["easy", "normal", "hard"];

    impl MenuSpec for Spec {
        type Screen = Screen;
        type Field = Field;
        type Action = Act;

        fn title(&self, screen: Screen) -> String {
            format!("{screen:?}")
        }

        fn items(&self, screen: Screen) -> Vec<MenuItem<Self>> {
            match screen {
                Screen::Home => vec![
                    MenuItem::new("Start", ItemKind::Action(Act::Start)),
                    MenuItem::new("Options", ItemKind::Open(Screen::Options)),
                ],
                Screen::Options => vec![
                    MenuItem::new(
                        "Mode",
                        ItemKind::Choice {
                            field: Field::Mode,
                            options: MODES.iter().map(|m| (*m).to_owned()).collect(),
                            selected: self.mode,
                        },
                    ),
                    MenuItem::new(
                        "Name",
                        ItemKind::Text {
                            field: Field::Name,
                            value: self.name.clone(),
                        },
                    ),
                    MenuItem::new("Deeper", ItemKind::Open(Screen::Deep)),
                    MenuItem::new("Back", ItemKind::Back),
                ],
                Screen::Deep => vec![MenuItem::new("Home", ItemKind::Home)],
            }
        }

        fn choose(&mut self, field: Field, option: usize) {
            if field == Field::Mode {
                self.mode = option;
            }
        }

        fn check_text(&self, _field: Field, value: &str) -> Result<(), String> {
            if (1..=8).contains(&value.chars().count()) {
                Ok(())
            } else {
                Err(format!("1 to 8 characters; kept {:?}", self.name))
            }
        }

        fn set_text(&mut self, field: Field, value: &str) -> Result<(), String> {
            self.check_text(field, value)?;
            value.clone_into(&mut self.name);
            Ok(())
        }
    }

    pub(crate) fn menu() -> Menu<Spec> {
        Menu::new(Spec::default(), Screen::Home)
    }

    #[test]
    fn links_and_back_navigate() {
        let mut menu = menu();
        assert!(!menu.can_go_back());
        let start = menu.revision();
        assert_eq!(menu.handle(MenuInput::Back), None);
        assert_eq!(
            menu.revision(),
            start,
            "back on the first screen does nothing"
        );

        assert_eq!(menu.handle(MenuInput::Activate(1)), None);
        assert_eq!(menu.screen(), Screen::Options);
        assert_eq!(menu.title(), "Options");
        assert!(menu.can_go_back());
        menu.handle(MenuInput::Activate(2));
        assert_eq!(menu.screen(), Screen::Deep);
        menu.handle(MenuInput::Back);
        assert_eq!(menu.screen(), Screen::Options);
        menu.handle(MenuInput::Activate(3));
        assert_eq!(menu.screen(), Screen::Home, "a Back item goes back");

        menu.handle(MenuInput::Activate(1));
        menu.handle(MenuInput::Activate(2));
        menu.handle(MenuInput::Activate(0));
        assert_eq!(
            menu.screen(),
            Screen::Home,
            "Home jumps to the first screen"
        );
        assert!(!menu.can_go_back());
        assert!(menu.revision() > start);
    }

    #[test]
    fn actions_are_returned_and_bad_indices_ignored() {
        let mut menu = menu();
        assert_eq!(menu.handle(MenuInput::Activate(0)), Some(Act::Start));
        let before = menu.revision();
        assert_eq!(menu.handle(MenuInput::Activate(9)), None);
        assert_eq!(menu.revision(), before);
    }

    #[test]
    fn choices_cycle_and_can_be_picked() {
        let mut menu = menu();
        menu.show(Screen::Options);
        for expected in [1, 2, 0] {
            let before = menu.revision();
            menu.handle(MenuInput::Activate(0));
            assert_eq!(menu.spec().mode, expected);
            assert!(menu.revision() > before);
        }
        menu.handle(MenuInput::Choose { item: 0, option: 2 });
        assert_eq!(menu.spec().mode, 2);
        menu.handle(MenuInput::Choose { item: 0, option: 3 });
        assert_eq!(menu.spec().mode, 2, "an option out of range is ignored");
        menu.handle(MenuInput::Choose { item: 1, option: 0 });
        assert_eq!(menu.spec().mode, 2, "not a choice item");
    }

    #[test]
    fn text_is_checked_before_it_is_stored() {
        let mut menu = menu();
        menu.show(Screen::Options);
        assert_eq!(menu.check_text(1, "Ada"), Ok(()));
        assert!(menu.check_text(1, "").is_err());
        assert!(menu.check_text(0, "Ada").is_err(), "not a text item");

        let before = menu.revision();
        menu.handle(MenuInput::SetText {
            item: 1,
            value: "Ada".to_owned(),
        });
        assert_eq!(menu.spec().name, "Ada");
        assert_eq!(menu.message(), None);
        assert_eq!(menu.revision(), before, "an accepted edit does not redraw");

        menu.handle(MenuInput::SetText {
            item: 1,
            value: "far too long".to_owned(),
        });
        assert_eq!(menu.spec().name, "Ada", "the previous value is kept");
        assert!(menu.message().is_some_and(|m| m.contains("Ada")));
        assert!(menu.revision() > before, "a rejected edit redraws");

        menu.handle(MenuInput::Activate(1));
        assert!(menu.message().is_some(), "activating text does nothing");
        menu.handle(MenuInput::Activate(0));
        assert_eq!(
            menu.message(),
            None,
            "a successful input clears the message"
        );
    }

    #[test]
    fn show_and_messages() {
        let mut menu = menu();
        menu.handle(MenuInput::Activate(1));
        menu.set_message(Some("hello".to_owned()));
        assert_eq!(menu.message(), Some("hello"));
        menu.show(Screen::Deep);
        assert_eq!(menu.screen(), Screen::Deep);
        assert!(!menu.can_go_back(), "show replaces the history");
        assert_eq!(menu.message(), None);
        let before = menu.revision();
        menu.spec_mut().mode = 1;
        assert!(menu.revision() > before, "editing the values redraws");
    }
}
