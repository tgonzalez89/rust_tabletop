//! The Tic-Tac-Toe menus: settings, screens, and turning settings into a [`Launch`].

use std::time::Duration;

use tabletop_net::address;
use tic_tac_toe::{ClockConfig, Config, Mark};

use crate::saves;
use crate::setup::{Launch, LeavePolicy, PlayerKind};
use tabletop_menu::text::{default_name, parse_name, sentence};
use tabletop_menu::{ItemKind, Menu, MenuItem, MenuSpec};
use tabletop_table::SaveList;

/// Ways to start a game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GameKind {
    /// Both seats on this machine.
    Local,
    /// Host a network game.
    Host,
    /// Join a network game.
    Join,
}

/// The menu screens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Screen {
    /// First screen.
    Main,
    /// Local game setup.
    Local,
    /// Host or join.
    Online,
    /// Hosting setup.
    Host,
    /// Joining setup.
    Join,
    /// Shared options.
    Options,
    /// Shown when a game ends.
    AfterGame,
    /// Saved games, to load.
    Saves,
    /// Saved games, to delete.
    DeleteSaves,
    /// Naming a save of the game in progress.
    #[cfg_attr(
        not(feature = "bevy"),
        expect(dead_code, reason = "the CLI asks for the name itself")
    )]
    SaveGame,
}

/// The editable values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Field {
    /// Who plays X locally.
    PlayerX,
    /// Who plays O locally.
    PlayerO,
    /// Who plays this machine's seat online.
    OnlinePlayer,
    /// What happens when the other player of a hosted game leaves.
    Leave,
    /// Whether hosted games allow takebacks.
    Takebacks,
    /// TCP port.
    Port,
    /// Host address to join.
    Address,
    /// Who moves first.
    First,
    /// Chess clock.
    Clock,
    /// Pause before AI moves.
    AiSpeed,
    /// RNG seed (empty for random).
    Seed,
    /// Name to save the game under.
    SaveName,
    /// This player's name, for hosts.
    Name,
}

/// What the menu asks the front end to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MenuAction {
    /// Start a game with the current settings.
    Start(GameKind),
    /// Go on with the newest unfinished save.
    Continue,
    /// Go on with the saved hosted game.
    ContinueHosted,
    /// Go on with save number `n` of the list.
    Load(usize),
    /// Delete save number `n` of the list.
    Delete(usize),
    /// Save the game in progress under the chosen name.
    Save,
    /// Back to the game in progress without saving.
    CancelSave,
    /// Exit the program.
    Quit,
}

/// What the front end should do after a menu action.
#[derive(Debug)]
pub(crate) enum Act {
    /// Start (or resume) a game.
    Start(Launch, GameKind),
    /// Save the game in progress under this name.
    #[cfg_attr(
        not(feature = "bevy"),
        expect(dead_code, reason = "the CLI asks for the name itself")
    )]
    Save(String),
    /// Back to the game in progress.
    CancelSave,
    /// Show this message and stay in the menu.
    Message(String),
    /// Exit the program.
    Quit,
}

const MARKS: [Mark; 2] = [Mark::X, Mark::O];
/// Chess clock choices: time per player and increment per move, in seconds.
const CLOCKS: [(Option<(u64, u64)>, &str); 4] = [
    (None, "Off"),
    (Some((15, 0)), "15 s"),
    (Some((60, 2)), "1 min + 2 s"),
    (Some((300, 5)), "5 min + 5 s"),
];
const AI_SPEEDS: [(u64, &str); 4] = [
    (0, "Instant"),
    (250, "Fast"),
    (500, "Normal"),
    (1000, "Slow"),
];

/// Everything the menus edit. Text values are validated when entered, so these are always
/// valid.
#[derive(Debug, Clone)]
pub(crate) struct Settings {
    player_x: PlayerKind,
    player_o: PlayerKind,
    online_player: PlayerKind,
    leave: LeavePolicy,
    takebacks: bool,
    port: u16,
    address: String,
    /// This player's name, for hosts.
    name: String,
    first: Mark,
    clock: usize,
    ai_speed: usize,
    /// `None` picks a new random seed for every game.
    seed: Option<u64>,
}

/// The default TCP port (9000 and other round numbers are often taken by other software).
pub(crate) const DEFAULT_PORT: u16 = 47321;

/// How a random seed is shown and typed.
const RANDOM: &str = "random";

impl Default for Settings {
    fn default() -> Self {
        Self {
            player_x: PlayerKind::Human,
            player_o: PlayerKind::strongest(),
            online_player: PlayerKind::Human,
            leave: LeavePolicy::Forfeit,
            takebacks: true,
            port: DEFAULT_PORT,
            address: "127.0.0.1".to_owned(),
            name: default_name(),
            first: Mark::X,
            clock: 0,
            ai_speed: 2,
            seed: None,
        }
    }
}

impl Settings {
    fn delay(&self) -> Duration {
        Duration::from_millis(AI_SPEEDS.get(self.ai_speed).map_or(500, |(ms, _)| *ms))
    }

    /// Build the launch request for `kind` (choosing a seed now if it is random).
    pub(crate) fn launch(&self, kind: GameKind) -> Launch {
        let seed = self.seed.unwrap_or_else(rand::random);
        let delay = self.delay();
        match kind {
            GameKind::Local => Launch::Local {
                x: self.player_x,
                o: self.player_o,
                config: self.config(),
                seed,
                delay,
            },
            GameKind::Host => Launch::Host {
                player: self.online_player,
                port: self.port,
                config: self.config(),
                seed,
                delay,
                leave: self.leave,
                takebacks: self.takebacks,
            },
            GameKind::Join => Launch::Join {
                player: self.online_player,
                address: self.address.clone(),
                port: self.port,
                delay,
                name: self.name.clone(),
            },
        }
    }

    /// The game options.
    fn config(&self) -> Config {
        Config {
            first: self.first,
            clock: CLOCKS.get(self.clock).and_then(|(clock, _)| *clock).map(
                |(initial, increment)| ClockConfig {
                    initial: Duration::from_secs(initial),
                    increment: Duration::from_secs(increment),
                },
            ),
        }
    }

    fn seed_text(&self) -> String {
        self.seed
            .map_or_else(|| RANDOM.to_owned(), |seed| seed.to_string())
    }
}

fn parse_port(text: &str) -> Result<u16, String> {
    address::parse_port(text).map_err(sentence)
}

fn parse_address(text: &str) -> Result<String, String> {
    address::parse_host(text).map_err(sentence)
}

fn parse_seed(text: &str) -> Result<Option<u64>, String> {
    let text = text.trim();
    if text.eq_ignore_ascii_case(RANDOM) {
        return Ok(None);
    }
    text.parse()
        .map(Some)
        .map_err(|_| format!("The seed must be a whole number or \"{RANDOM}\""))
}

fn parse_save_name(text: &str) -> Result<String, String> {
    let name = text.trim();
    if !name.chars().any(char::is_alphanumeric) {
        Err("The name needs a letter or a digit".to_owned())
    } else if name.chars().count() > 40 {
        Err("The name can be at most 40 characters".to_owned())
    } else {
        Ok(name.to_owned())
    }
}

/// The menu definition: settings plus what the after-game screen should say.
#[derive(Debug, Default)]
pub(crate) struct AppMenu {
    /// Current settings.
    pub(crate) settings: Settings,
    last_game: Option<GameKind>,
    last_result: String,
    /// Saved games.
    saves: SaveList,
    /// The name to save the game in progress under.
    save_name: String,
}

impl AppMenu {
    /// A menu on the main screen with default settings.
    pub(crate) fn new_menu() -> Menu<Self> {
        Menu::new(Self::default(), Screen::Main)
    }

    /// Read the list of saved games again.
    pub(crate) fn refresh_saves(&mut self) {
        self.saves.refresh(saves::dir());
    }

    /// Offer to save the game in progress, under `name` unless changed.
    #[cfg_attr(
        not(feature = "bevy"),
        expect(dead_code, reason = "the CLI asks for the name itself")
    )]
    pub(crate) fn start_saving(&mut self, name: String) {
        self.save_name = name;
    }

    /// Carry out `action`: what is left for the front end to do.
    pub(crate) fn act(&mut self, action: MenuAction) -> Act {
        match action {
            MenuAction::Start(kind) => Act::Start(self.settings.launch(kind), kind),
            MenuAction::Continue => match self.saves.latest() {
                Some((index, _)) => self.load(index),
                None => Act::Message("There is no game to continue.".to_owned()),
            },
            MenuAction::ContinueHosted => self.load_hosted(),
            MenuAction::Load(index) => self.load(index),
            MenuAction::Delete(index) => Act::Message(self.saves.delete(index)),
            MenuAction::Save => Act::Save(self.save_name.clone()),
            MenuAction::CancelSave => Act::CancelSave,
            MenuAction::Quit => Act::Quit,
        }
    }

    fn load(&self, index: usize) -> Act {
        match self.saves.load(index) {
            Ok(file) => Act::Start(
                Launch::Resume {
                    file: Box::new(file),
                    delay: self.settings.delay(),
                },
                GameKind::Local,
            ),
            Err(message) => Act::Message(message),
        }
    }

    fn load_hosted(&self) -> Act {
        match self.saves.load_hosted() {
            Ok(file) => Act::Start(
                Launch::ResumeHosted {
                    file: Box::new(file),
                    player: self.settings.online_player,
                    port: self.settings.port,
                    delay: self.settings.delay(),
                    leave: self.settings.leave,
                    takebacks: self.settings.takebacks,
                },
                GameKind::Host,
            ),
            Err(message) => Act::Message(message),
        }
    }

    /// Remember how the last game went, for the after-game screen.
    pub(crate) fn finish(&mut self, kind: GameKind, result: String) {
        self.last_game = Some(kind);
        self.last_result = result;
    }

    fn player_choice(label: &str, field: Field, value: PlayerKind) -> MenuItem<Self> {
        MenuItem::new(
            label,
            ItemKind::Choice {
                field,
                options: PlayerKind::all()
                    .into_iter()
                    .map(PlayerKind::label)
                    .collect(),
                selected: PlayerKind::all()
                    .iter()
                    .position(|k| *k == value)
                    .unwrap_or(0),
            },
        )
    }

    /// The hosting screen.
    fn host_items(&self) -> Vec<MenuItem<Self>> {
        let s = &self.settings;
        vec![
            Self::player_choice("Your player", Field::OnlinePlayer, s.online_player),
            Self::text("Port", Field::Port, &s.port.to_string()),
            MenuItem::new(
                "If the other player leaves",
                ItemKind::Choice {
                    field: Field::Leave,
                    options: LeavePolicy::ALL
                        .iter()
                        .map(|(_, l)| (*l).to_owned())
                        .collect(),
                    selected: LeavePolicy::ALL
                        .iter()
                        .position(|(p, _)| *p == s.leave)
                        .unwrap_or(0),
                },
            ),
            MenuItem::new(
                "Takebacks",
                ItemKind::Choice {
                    field: Field::Takebacks,
                    options: vec!["Off".to_owned(), "If the other player agrees".to_owned()],
                    selected: usize::from(s.takebacks),
                },
            ),
            MenuItem::new(
                "Start hosting",
                ItemKind::Action(MenuAction::Start(GameKind::Host)),
            ),
            MenuItem::new("Back", ItemKind::Back),
        ]
    }

    /// The saved games, each to load (or delete).
    fn save_items(&self, deleting: bool) -> Vec<MenuItem<Self>> {
        let mut items: Vec<MenuItem<Self>> = self
            .saves
            .saves()
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let action = if deleting {
                    MenuAction::Delete(index)
                } else {
                    MenuAction::Load(index)
                };
                MenuItem::new(entry.label(), ItemKind::Action(action))
            })
            .collect();
        if !deleting && !self.saves.saves().is_empty() {
            items.push(MenuItem::new(
                "Delete a saved game",
                ItemKind::Open(Screen::DeleteSaves),
            ));
        }
        items.push(MenuItem::new("Back", ItemKind::Back));
        items
    }

    /// "Continue: ..." if there is an unfinished save.
    fn continue_item(&self) -> Option<MenuItem<Self>> {
        self.saves.latest().map(|(_, entry)| {
            MenuItem::new(
                format!("Continue: {}", entry.label()),
                ItemKind::Action(MenuAction::Continue),
            )
        })
    }

    fn text(label: &str, field: Field, value: &str) -> MenuItem<Self> {
        MenuItem::new(
            label,
            ItemKind::Text {
                field,
                value: value.to_owned(),
            },
        )
    }
}

impl MenuSpec for AppMenu {
    type Screen = Screen;
    type Field = Field;
    type Action = MenuAction;

    fn title(&self, screen: Screen) -> String {
        match screen {
            Screen::Main => "Tic-Tac-Toe".to_owned(),
            Screen::Local => "Play locally".to_owned(),
            Screen::Online => "Play online".to_owned(),
            Screen::Host => "Host a game".to_owned(),
            Screen::Join => "Join a game".to_owned(),
            Screen::Options => "Options".to_owned(),
            Screen::AfterGame => self.last_result.clone(),
            Screen::Saves => "Saved games".to_owned(),
            Screen::DeleteSaves => "Delete a saved game".to_owned(),
            Screen::SaveGame => "Save the game".to_owned(),
        }
    }

    fn items(&self, screen: Screen) -> Vec<MenuItem<Self>> {
        let s = &self.settings;
        match screen {
            Screen::Main => {
                let mut items: Vec<MenuItem<Self>> = self.continue_item().into_iter().collect();
                items.push(MenuItem::new("Play locally", ItemKind::Open(Screen::Local)));
                items.push(MenuItem::new("Play online", ItemKind::Open(Screen::Online)));
                if !self.saves.saves().is_empty() {
                    items.push(MenuItem::new("Saved games", ItemKind::Open(Screen::Saves)));
                }
                items.push(MenuItem::new("Options", ItemKind::Open(Screen::Options)));
                items.push(MenuItem::new("Quit", ItemKind::Action(MenuAction::Quit)));
                items
            }
            Screen::Saves => self.save_items(false),
            Screen::DeleteSaves => self.save_items(true),
            Screen::SaveGame => vec![
                Self::text("Name", Field::SaveName, &self.save_name),
                MenuItem::new("Save", ItemKind::Action(MenuAction::Save)),
                MenuItem::new("Back to the game", ItemKind::Action(MenuAction::CancelSave)),
            ],
            Screen::Local => vec![
                Self::player_choice("Player X", Field::PlayerX, s.player_x),
                Self::player_choice("Player O", Field::PlayerO, s.player_o),
                MenuItem::new(
                    "Start",
                    ItemKind::Action(MenuAction::Start(GameKind::Local)),
                ),
                MenuItem::new("Back", ItemKind::Back),
            ],
            Screen::Online => {
                let mut items: Vec<MenuItem<Self>> = self
                    .saves
                    .hosted()
                    .into_iter()
                    .map(|entry| {
                        MenuItem::new(
                            format!("Continue hosted game: {}", entry.label()),
                            ItemKind::Action(MenuAction::ContinueHosted),
                        )
                    })
                    .collect();
                items.push(MenuItem::new("Host a game", ItemKind::Open(Screen::Host)));
                items.push(MenuItem::new("Join a game", ItemKind::Open(Screen::Join)));
                items.push(MenuItem::new("Back", ItemKind::Back));
                items
            }
            Screen::Host => self.host_items(),
            Screen::Join => vec![
                Self::player_choice("Your player", Field::OnlinePlayer, s.online_player),
                Self::text("Your name", Field::Name, &s.name),
                Self::text("Address", Field::Address, &s.address),
                Self::text("Port", Field::Port, &s.port.to_string()),
                MenuItem::new(
                    "Connect",
                    ItemKind::Action(MenuAction::Start(GameKind::Join)),
                ),
                MenuItem::new("Back", ItemKind::Back),
            ],
            Screen::Options => vec![
                MenuItem::new(
                    "First player",
                    ItemKind::Choice {
                        field: Field::First,
                        options: MARKS.iter().map(ToString::to_string).collect(),
                        selected: MARKS.iter().position(|m| *m == s.first).unwrap_or(0),
                    },
                ),
                MenuItem::new(
                    "Chess clock",
                    ItemKind::Choice {
                        field: Field::Clock,
                        options: CLOCKS.iter().map(|(_, l)| (*l).to_owned()).collect(),
                        selected: s.clock,
                    },
                ),
                MenuItem::new(
                    "AI speed",
                    ItemKind::Choice {
                        field: Field::AiSpeed,
                        options: AI_SPEEDS.iter().map(|(_, l)| (*l).to_owned()).collect(),
                        selected: s.ai_speed,
                    },
                ),
                Self::text("Seed", Field::Seed, &s.seed_text()),
                MenuItem::new("Back", ItemKind::Back),
            ],
            Screen::AfterGame => {
                let mut items = Vec::new();
                if let Some(kind) = self.last_game {
                    items.push(MenuItem::new(
                        "Play again",
                        ItemKind::Action(MenuAction::Start(kind)),
                    ));
                }
                items.push(MenuItem::new("Main menu", ItemKind::Home));
                items.push(MenuItem::new("Quit", ItemKind::Action(MenuAction::Quit)));
                items
            }
        }
    }

    fn choose(&mut self, field: Field, option: usize) {
        let s = &mut self.settings;
        let player = PlayerKind::all().get(option).copied();
        match field {
            Field::PlayerX => s.player_x = player.unwrap_or(s.player_x),
            Field::PlayerO => s.player_o = player.unwrap_or(s.player_o),
            Field::OnlinePlayer => s.online_player = player.unwrap_or(s.online_player),
            Field::Leave => {
                s.leave = LeavePolicy::ALL.get(option).map_or(s.leave, |(p, _)| *p);
            }
            Field::Takebacks => s.takebacks = option == 1,
            Field::First => s.first = MARKS.get(option).copied().unwrap_or(s.first),
            Field::Clock => {
                if option < CLOCKS.len() {
                    s.clock = option;
                }
            }
            Field::AiSpeed => {
                if option < AI_SPEEDS.len() {
                    s.ai_speed = option;
                }
            }
            Field::Port | Field::Address | Field::Seed | Field::SaveName | Field::Name => {}
        }
    }

    fn check_text(&self, field: Field, value: &str) -> Result<(), String> {
        match field {
            Field::Port => parse_port(value).map(drop),
            Field::Address => parse_address(value).map(drop),
            Field::Seed => parse_seed(value).map(drop),
            Field::SaveName => parse_save_name(value).map(drop),
            Field::Name => parse_name(value).map(drop),
            Field::PlayerX
            | Field::PlayerO
            | Field::OnlinePlayer
            | Field::First
            | Field::Clock
            | Field::AiSpeed
            | Field::Leave
            | Field::Takebacks => Err("not a text field".to_owned()),
        }
    }

    fn set_text(&mut self, field: Field, value: &str) -> Result<(), String> {
        let s = &mut self.settings;
        let kept = match field {
            Field::Port => match parse_port(value) {
                Ok(port) => {
                    s.port = port;
                    return Ok(());
                }
                Err(error) => (error, s.port.to_string()),
            },
            Field::Address => match parse_address(value) {
                Ok(address) => {
                    s.address = address;
                    return Ok(());
                }
                Err(error) => (error, s.address.clone()),
            },
            Field::Seed => match parse_seed(value) {
                Ok(seed) => {
                    s.seed = seed;
                    return Ok(());
                }
                Err(error) => (error, s.seed_text()),
            },
            Field::Name => match parse_name(value) {
                Ok(name) => {
                    self.settings.name = name;
                    return Ok(());
                }
                Err(error) => (error, self.settings.name.clone()),
            },
            Field::SaveName => match parse_save_name(value) {
                Ok(name) => {
                    self.save_name = name;
                    return Ok(());
                }
                Err(error) => (error, self.save_name.clone()),
            },
            Field::PlayerX
            | Field::PlayerO
            | Field::OnlinePlayer
            | Field::First
            | Field::Clock
            | Field::AiSpeed
            | Field::Leave
            | Field::Takebacks => return Err("not a text field".to_owned()),
        };
        let (error, previous) = kept;
        Err(format!("{error}; kept {previous}."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tabletop_menu::MenuInput;

    fn labels(menu: &Menu<AppMenu>) -> Vec<String> {
        menu.items().into_iter().map(|i| i.label).collect()
    }

    #[test]
    fn navigates_into_submenus_and_back() {
        let mut menu = AppMenu::new_menu();
        assert_eq!(menu.handle(MenuInput::Activate(1)), None);
        assert_eq!(menu.screen(), Screen::Online);
        menu.handle(MenuInput::Activate(0));
        assert_eq!(menu.screen(), Screen::Host);
        menu.handle(MenuInput::Back);
        menu.handle(MenuInput::Back);
        assert_eq!(menu.screen(), Screen::Main);
        menu.handle(MenuInput::Back);
        assert_eq!(
            menu.screen(),
            Screen::Main,
            "back on the first screen stays"
        );
    }

    #[test]
    fn choices_cycle_and_can_be_picked() {
        let mut menu = AppMenu::new_menu();
        menu.handle(MenuInput::Activate(0));
        menu.handle(MenuInput::Activate(1)); // Player O: Hard AI -> Human
        assert_eq!(menu.spec().settings.player_o, PlayerKind::Human);
        menu.handle(MenuInput::Choose { item: 0, option: 1 });
        assert_eq!(menu.spec().settings.player_x, PlayerKind::Ai("easy"));
        menu.handle(MenuInput::Choose { item: 0, option: 9 });
        assert_eq!(menu.spec().settings.player_x, PlayerKind::Ai("easy"));
    }

    #[test]
    fn start_returns_the_action() {
        let mut menu = AppMenu::new_menu();
        menu.handle(MenuInput::Activate(0));
        assert_eq!(
            menu.handle(MenuInput::Activate(2)),
            Some(MenuAction::Start(GameKind::Local))
        );
    }

    #[test]
    fn invalid_text_is_rejected_and_the_previous_value_kept() -> Result<(), String> {
        let mut menu = AppMenu::new_menu();
        menu.handle(MenuInput::Activate(1));
        menu.handle(MenuInput::Activate(0));
        menu.handle(MenuInput::SetText {
            item: 1,
            value: "9100".to_owned(),
        });
        assert_eq!(menu.message(), None);
        menu.handle(MenuInput::SetText {
            item: 1,
            value: "99999".to_owned(),
        });
        let message = menu.message().ok_or("no error shown")?;
        assert!(message.contains("kept 9100"), "{message}");
        match menu.spec().settings.launch(GameKind::Host) {
            Launch::Host { port, .. } => assert_eq!(port, 9100),
            other => return Err(format!("unexpected launch {other:?}")),
        }
        Ok(())
    }

    #[test]
    fn seed_is_random_or_a_number() -> Result<(), String> {
        let mut menu = AppMenu::new_menu();
        menu.handle(MenuInput::Activate(2));
        let seed_item = 3;
        let shown = |menu: &Menu<AppMenu>| match menu.items().into_iter().nth(seed_item) {
            Some(MenuItem {
                kind: ItemKind::Text { value, .. },
                ..
            }) => value,
            _ => String::new(),
        };
        assert_eq!(shown(&menu), "random");

        for bad in ["", "abc", "-1", "1.5"] {
            menu.handle(MenuInput::SetText {
                item: seed_item,
                value: bad.to_owned(),
            });
            assert!(menu.message().is_some(), "{bad:?} must be rejected");
            assert_eq!(shown(&menu), "random", "{bad:?} must keep the old value");
        }

        menu.handle(MenuInput::SetText {
            item: seed_item,
            value: " 42 ".to_owned(),
        });
        assert_eq!(menu.message(), None);
        assert_eq!(shown(&menu), "42");
        match menu.spec().settings.launch(GameKind::Local) {
            Launch::Local { seed, .. } => assert_eq!(seed, 42),
            other => return Err(format!("unexpected launch {other:?}")),
        }

        menu.handle(MenuInput::SetText {
            item: seed_item,
            value: "Random".to_owned(),
        });
        assert_eq!(shown(&menu), "random");
        assert!(menu.check_text(seed_item, "7").is_ok());
        assert!(menu.check_text(seed_item, "x").is_err());
        Ok(())
    }

    #[test]
    fn after_game_offers_a_rematch() {
        let mut menu = AppMenu::new_menu();
        menu.spec_mut()
            .finish(GameKind::Host, "Winner: X".to_owned());
        menu.show(Screen::AfterGame);
        assert_eq!(menu.title(), "Winner: X");
        assert_eq!(labels(&menu), ["Play again", "Main menu", "Quit"]);
        assert_eq!(
            menu.handle(MenuInput::Activate(0)),
            Some(MenuAction::Start(GameKind::Host))
        );
        menu.handle(MenuInput::Activate(1));
        assert_eq!(menu.screen(), Screen::Main);
    }

    #[test]
    fn the_chess_clock_option_reaches_the_game_config() -> Result<(), String> {
        let mut menu = AppMenu::new_menu();
        let config = |menu: &Menu<AppMenu>| match menu.spec().settings.launch(GameKind::Host) {
            Launch::Host { config, .. } => Ok(config),
            other => Err(format!("unexpected launch {other:?}")),
        };
        assert_eq!(config(&menu)?.clock, None, "untimed by default");
        menu.handle(MenuInput::Activate(2));
        menu.handle(MenuInput::Choose { item: 1, option: 2 });
        assert_eq!(
            config(&menu)?.clock,
            Some(ClockConfig {
                initial: Duration::from_secs(60),
                increment: Duration::from_secs(2),
            })
        );
        Ok(())
    }
}
