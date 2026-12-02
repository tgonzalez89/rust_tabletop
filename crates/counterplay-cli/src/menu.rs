//! The menus: settings, screens, and turning settings into a [`Launch`].

use std::time::Duration;

use counterplay::Config;
use counterplay::ai::ais;
use counterplay::game::{MAX_PLAYERS, MIN_PLAYERS};
use tabletop_menu::text::{default_name, parse_name, sentence};
use tabletop_menu::{ItemKind, Menu, MenuItem, MenuSpec};
use tabletop_net::address;
use tabletop_table::SaveList;

use crate::saves;
use crate::setup::{Launch, LeavePolicy};

/// Ways to start a game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GameKind {
    /// You against computer players.
    Local,
    /// Host a network game (computer players fill the empty seats).
    Host,
    /// Join a network game.
    Join,
}

/// The menu screens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Screen {
    /// First screen.
    Main,
    /// Hosting setup.
    Host,
    /// Joining setup.
    Join,
    /// Game options.
    Options,
    /// Shown when a game ends.
    AfterGame,
    /// Saved games, to load.
    Saves,
    /// Saved games, to delete.
    DeleteSaves,
}

/// The editable values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Field {
    /// Players at the table.
    Players,
    /// Remote players to wait for when hosting.
    Remote,
    /// Starting hand size.
    HandSize,
    /// Turn timer.
    TurnTime,
    /// Response window timer.
    ResponseTime,
    /// Pause before computer moves.
    AiSpeed,
    /// Which computer player.
    Ai,
    /// What happens when a remote player leaves.
    Leave,
    /// Whether hosted games allow takebacks.
    Takebacks,
    /// TCP port.
    Port,
    /// Host address to join.
    Address,
    /// Your name, for hosts.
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
    /// Exit the program.
    Quit,
}

/// What the front end should do after a menu action.
#[derive(Debug)]
pub(crate) enum Act {
    /// Start (or resume) a game.
    Start(Launch, GameKind),
    /// Show this message and stay in the menu.
    Message(String),
    /// Exit the program.
    Quit,
}

const HAND_SIZES: [u8; 3] = [5, 7, 9];
const TURN_TIMES: [(Option<u64>, &str); 4] = [
    (None, "Off"),
    (Some(15), "15 s"),
    (Some(30), "30 s"),
    (Some(60), "60 s"),
];
const RESPONSE_TIMES: [(Option<u64>, &str); 4] = [
    (None, "Wait for everyone"),
    (Some(3), "3 s"),
    (Some(5), "5 s"),
    (Some(10), "10 s"),
];
const AI_SPEEDS: [(u64, &str); 4] = [
    (0, "Instant"),
    (300, "Fast"),
    (800, "Normal"),
    (1500, "Slow"),
];

/// The default TCP port.
const DEFAULT_PORT: u16 = 47322;

/// Everything the menus edit (always valid).
#[derive(Debug, Clone)]
pub(crate) struct Settings {
    players: u8,
    remote: u8,
    hand_size: usize,
    turn_time: usize,
    response_time: usize,
    ai_speed: usize,
    /// Index into the game's computer players.
    ai: usize,
    /// Index into [`LeavePolicy::ALL`].
    leave: usize,
    /// Hosted games allow takebacks (if the others agree).
    takebacks: bool,
    port: u16,
    address: String,
    /// Your name, for hosts.
    name: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            players: 3,
            remote: 1,
            hand_size: 1,
            turn_time: 2,
            response_time: 2,
            ai_speed: 2,
            ai: 0,
            leave: 0,
            takebacks: true,
            port: DEFAULT_PORT,
            address: "127.0.0.1".to_owned(),
            name: default_name(),
        }
    }
}

fn secs(choice: Option<&(Option<u64>, &str)>) -> Option<Duration> {
    choice.and_then(|(s, _)| *s).map(Duration::from_secs)
}

impl Settings {
    fn delay(&self) -> Duration {
        Duration::from_millis(AI_SPEEDS.get(self.ai_speed).map_or(800, |(ms, _)| *ms))
    }

    fn ai(&self) -> &'static str {
        ais()
            .get(self.ai)
            .or_else(|| ais().first())
            .map_or("", |ai| ai.id)
    }

    /// Build the launch request for `kind`.
    pub(crate) fn launch(&self, kind: GameKind) -> Launch {
        let delay = self.delay();
        match kind {
            GameKind::Local => Launch::Local {
                config: self.config(),
                seed: rand::random(),
                delay,
                ai: self.ai(),
            },
            GameKind::Host => Launch::Host {
                config: self.config(),
                remote: self.remote.min(self.players - 1),
                port: self.port,
                seed: rand::random(),
                delay,
                ai: self.ai(),
                leave: LeavePolicy::at(self.leave),
                takebacks: self.takebacks,
            },
            GameKind::Join => Launch::Join {
                address: self.address.clone(),
                port: self.port,
                name: self.name.clone(),
            },
        }
    }

    fn config(&self) -> Config {
        Config {
            players: self.players,
            hand_size: HAND_SIZES.get(self.hand_size).copied().unwrap_or(7),
            turn_time: secs(TURN_TIMES.get(self.turn_time)),
            response_time: secs(RESPONSE_TIMES.get(self.response_time)),
        }
    }
}

/// The menu definition: settings plus what the after-game screen should say.
#[derive(Debug, Default)]
pub(crate) struct CpMenu {
    /// The current settings.
    pub(crate) settings: Settings,
    last_game: Option<GameKind>,
    last_result: String,
    /// Saved games.
    saves: SaveList,
}

impl CpMenu {
    /// The menu, on the main screen.
    pub(crate) fn new_menu() -> Menu<Self> {
        Menu::new(Self::default(), Screen::Main)
    }

    /// Read the list of saved games again.
    pub(crate) fn refresh_saves(&mut self) {
        self.saves.refresh(saves::dir());
    }

    fn load_hosted(&self) -> Act {
        match self.saves.load_hosted() {
            Ok(file) => Act::Start(
                Launch::ResumeHosted {
                    file: Box::new(file),
                    port: self.settings.port,
                    delay: self.settings.delay(),
                    leave: LeavePolicy::at(self.settings.leave),
                    takebacks: self.settings.takebacks,
                },
                GameKind::Host,
            ),
            Err(message) => Act::Message(message),
        }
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

    /// Remember how the last game ended, for the after-game screen.
    pub(crate) fn finish(&mut self, kind: GameKind, result: String) {
        self.last_game = Some(kind);
        self.last_result = result;
    }

    fn choice(label: &str, field: Field, options: Vec<String>, selected: usize) -> MenuItem<Self> {
        MenuItem::new(
            label,
            ItemKind::Choice {
                field,
                options,
                selected,
            },
        )
    }

    /// The first screen.
    fn main_items(&self) -> Vec<MenuItem<Self>> {
        let mut items: Vec<MenuItem<Self>> = self.continue_item().into_iter().collect();
        items.push(MenuItem::new(
            "Play against the computer",
            ItemKind::Action(MenuAction::Start(GameKind::Local)),
        ));
        if let Some(entry) = self.saves.hosted() {
            items.push(MenuItem::new(
                format!("Continue hosted game: {}", entry.label()),
                ItemKind::Action(MenuAction::ContinueHosted),
            ));
        }
        items.push(MenuItem::new("Host a game", ItemKind::Open(Screen::Host)));
        items.push(MenuItem::new("Join a game", ItemKind::Open(Screen::Join)));
        items.push(MenuItem::new("Options", ItemKind::Open(Screen::Options)));
        if !self.saves.saves().is_empty() {
            items.push(MenuItem::new("Saved games", ItemKind::Open(Screen::Saves)));
        }
        items.push(MenuItem::new("Quit", ItemKind::Action(MenuAction::Quit)));
        items
    }

    /// The hosting screen.
    fn host_items(&self) -> Vec<MenuItem<Self>> {
        let s = &self.settings;
        vec![
            Self::choice(
                "Remote players (computer fills the rest)",
                Field::Remote,
                (1..s.players).map(|n| n.to_string()).collect(),
                usize::from(s.remote.min(s.players - 1).saturating_sub(1)),
            ),
            MenuItem::new(
                "Port",
                ItemKind::Text {
                    field: Field::Port,
                    value: s.port.to_string(),
                },
            ),
            Self::choice(
                "If a player leaves",
                Field::Leave,
                LeavePolicy::ALL
                    .iter()
                    .map(|(_, l)| (*l).to_owned())
                    .collect(),
                s.leave,
            ),
            Self::choice(
                "Takebacks",
                Field::Takebacks,
                vec!["Off".to_owned(), "If the others agree".to_owned()],
                usize::from(s.takebacks),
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

    fn labels(options: &[(Option<u64>, &str)]) -> Vec<String> {
        options.iter().map(|(_, l)| (*l).to_owned()).collect()
    }
}

impl MenuSpec for CpMenu {
    type Screen = Screen;
    type Field = Field;
    type Action = MenuAction;

    fn title(&self, screen: Screen) -> String {
        match screen {
            Screen::Main => "Counterplay".to_owned(),
            Screen::Host => "Host a game".to_owned(),
            Screen::Join => "Join a game".to_owned(),
            Screen::Options => "Options".to_owned(),
            Screen::AfterGame => self.last_result.clone(),
            Screen::Saves => "Saved games".to_owned(),
            Screen::DeleteSaves => "Delete a saved game".to_owned(),
        }
    }

    fn items(&self, screen: Screen) -> Vec<MenuItem<Self>> {
        let s = &self.settings;
        match screen {
            Screen::Main => self.main_items(),
            Screen::Saves => self.save_items(false),
            Screen::DeleteSaves => self.save_items(true),
            Screen::Host => self.host_items(),
            Screen::Join => vec![
                MenuItem::new(
                    "Your name",
                    ItemKind::Text {
                        field: Field::Name,
                        value: s.name.clone(),
                    },
                ),
                MenuItem::new(
                    "Address",
                    ItemKind::Text {
                        field: Field::Address,
                        value: s.address.clone(),
                    },
                ),
                MenuItem::new(
                    "Port",
                    ItemKind::Text {
                        field: Field::Port,
                        value: s.port.to_string(),
                    },
                ),
                MenuItem::new(
                    "Connect",
                    ItemKind::Action(MenuAction::Start(GameKind::Join)),
                ),
                MenuItem::new("Back", ItemKind::Back),
            ],
            Screen::Options => vec![
                Self::choice(
                    "Players",
                    Field::Players,
                    (MIN_PLAYERS..=MAX_PLAYERS).map(|n| n.to_string()).collect(),
                    usize::from(s.players - MIN_PLAYERS),
                ),
                Self::choice(
                    "Hand size",
                    Field::HandSize,
                    HAND_SIZES.iter().map(ToString::to_string).collect(),
                    s.hand_size,
                ),
                Self::choice(
                    "Turn timer (then you draw)",
                    Field::TurnTime,
                    Self::labels(&TURN_TIMES),
                    s.turn_time,
                ),
                Self::choice(
                    "Time to answer with a Cancel",
                    Field::ResponseTime,
                    Self::labels(&RESPONSE_TIMES),
                    s.response_time,
                ),
                Self::choice(
                    "Computer speed",
                    Field::AiSpeed,
                    AI_SPEEDS.iter().map(|(_, l)| (*l).to_owned()).collect(),
                    s.ai_speed,
                ),
                Self::choice(
                    "Computer players",
                    Field::Ai,
                    ais().iter().map(|ai| ai.name.to_owned()).collect(),
                    s.ai,
                ),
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
        let small = u8::try_from(option).ok();
        match field {
            Field::Players => {
                if let Some(players) = small.map(|o| o + MIN_PLAYERS).filter(|p| *p <= MAX_PLAYERS)
                {
                    s.players = players;
                    s.remote = s.remote.min(players - 1);
                }
            }
            Field::Remote => {
                if let Some(remote) = small.map(|o| o + 1).filter(|r| *r < s.players) {
                    s.remote = remote;
                }
            }
            Field::HandSize if option < HAND_SIZES.len() => s.hand_size = option,
            Field::TurnTime if option < TURN_TIMES.len() => s.turn_time = option,
            Field::ResponseTime if option < RESPONSE_TIMES.len() => s.response_time = option,
            Field::AiSpeed if option < AI_SPEEDS.len() => s.ai_speed = option,
            Field::Ai if option < ais().len() => s.ai = option,
            Field::Leave if option < LeavePolicy::ALL.len() => s.leave = option,
            Field::Takebacks if option < 2 => s.takebacks = option == 1,
            _ => {}
        }
    }

    fn check_text(&self, field: Field, value: &str) -> Result<(), String> {
        match field {
            Field::Port => address::parse_port(value).map(drop).map_err(sentence),
            Field::Address => address::parse_host(value).map(drop).map_err(sentence),
            Field::Name => parse_name(value).map(drop),
            _ => Err("not a text field".to_owned()),
        }
    }

    fn set_text(&mut self, field: Field, value: &str) -> Result<(), String> {
        let s = &mut self.settings;
        match field {
            Field::Port => match address::parse_port(value) {
                Ok(port) => {
                    s.port = port;
                    Ok(())
                }
                Err(error) => Err(format!("{}; kept {}.", sentence(error), s.port)),
            },
            Field::Address => match address::parse_host(value) {
                Ok(host) => {
                    s.address = host;
                    Ok(())
                }
                Err(error) => Err(format!("{}; kept {}.", sentence(error), s.address)),
            },
            Field::Name => match parse_name(value) {
                Ok(name) => {
                    s.name = name;
                    Ok(())
                }
                Err(error) => Err(format!("{error}; kept {}.", s.name)),
            },
            _ => Err("not a text field".to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tabletop_menu::MenuInput;

    #[test]
    fn remote_players_stay_below_the_table_size() {
        let mut menu = CpMenu::new_menu();
        menu.handle(MenuInput::Activate(3)); // Options
        menu.handle(MenuInput::Choose { item: 0, option: 3 }); // 5 players
        menu.handle(MenuInput::Back);
        menu.handle(MenuInput::Activate(1)); // Host
        menu.handle(MenuInput::Choose { item: 0, option: 3 }); // 4 remote
        assert!(matches!(
            menu.spec().settings.launch(GameKind::Host),
            Launch::Host {
                remote: 4,
                config: Config { players: 5, .. },
                ..
            }
        ));
        menu.handle(MenuInput::Back);
        menu.handle(MenuInput::Activate(3));
        menu.handle(MenuInput::Choose { item: 0, option: 0 }); // 2 players
        assert!(matches!(
            menu.spec().settings.launch(GameKind::Host),
            Launch::Host {
                remote: 1,
                config: Config { players: 2, .. },
                ..
            }
        ));
    }

    #[test]
    fn timers_reach_the_config() -> Result<(), String> {
        let mut menu = CpMenu::new_menu();
        menu.handle(MenuInput::Activate(3));
        menu.handle(MenuInput::Choose { item: 2, option: 0 }); // no turn timer
        menu.handle(MenuInput::Choose { item: 3, option: 1 }); // 3 s to answer
        let Launch::Local { config, .. } = menu.spec().settings.launch(GameKind::Local) else {
            return Err("expected a local game".to_owned());
        };
        assert_eq!(config.turn_time, None);
        assert_eq!(config.response_time, Some(Duration::from_secs(3)));
        Ok(())
    }
}
