//! Terminal front end: numbered menus, then the board.

use std::time::Duration;

use tabletop_session::Ask;
use tic_tac_toe::{BOARD_SIZE, Cell, Mark};

use super::{Board, Model};
use crate::menu::app::{Act, AppMenu, Screen};
use crate::setup::{Pending, Seating, Table};
use tabletop_menu::cli::{InputClosed, Keyboard, prompt, run_menu};
use tabletop_table::{LEFT_GAME, ShareInfo};

const POLL_INTERVAL: Duration = Duration::from_millis(30);

type CliResult<T> = Result<T, Box<dyn std::error::Error>>;

/// Run the menus and games until the user quits or input ends.
pub(crate) fn run() -> CliResult<()> {
    let keyboard = Keyboard::spawn();
    let mut menu = AppMenu::new_menu();
    loop {
        menu.spec_mut().refresh_saves();
        let Some(action) = run_menu(&mut menu, &keyboard)? else {
            return Ok(());
        };
        let (launch, kind) = match menu.spec_mut().act(action) {
            Act::Start(launch, kind) => (launch, kind),
            Act::Message(message) => {
                menu.set_message(Some(message));
                continue;
            }
            Act::Save(_) | Act::CancelSave => continue,
            Act::Quit => return Ok(()),
        };
        println!("\n{}", launch.waiting_text());
        let share = launch.share_info();
        let early = launch.can_start_early();
        let pending = crate::setup::spawn(launch);
        let mut players = match wait_for_setup(&pending, share, early, &keyboard)? {
            Setup::Ready(players) => *players,
            Setup::Cancelled => continue,
            Setup::Failed(message) => {
                menu.set_message(Some(message));
                continue;
            }
            Setup::InputClosed => return Ok(()),
        };
        let Some(result) = play(&mut players, &keyboard)? else {
            return Ok(());
        };
        drop(players);
        menu.spec_mut().finish(kind, result);
        menu.show(Screen::AfterGame);
    }
}

enum Setup {
    Ready(Box<Table>),
    Cancelled,
    Failed(String),
    InputClosed,
}

/// Wait for the game to be set up; pressing Enter cancels.
fn wait_for_setup(
    pending: &Pending,
    mut share: Option<ShareInfo>,
    early: bool,
    keyboard: &Keyboard,
) -> CliResult<Setup> {
    if let Some(share) = &share {
        println!("Share these with the other player (Address and Port):");
        println!("  Local network: {}", share.local_text());
        println!("  Internet:      {}", share.public_text());
        println!("  Port:          {}", share.port);
        println!("  Note: {}", share.internet_note());
    }
    if early {
        println!("(Type 's' to start without the missing player; press Enter to cancel.)");
    } else {
        println!("(Press Enter to cancel.)");
    }
    loop {
        while let Some(text) = pending.progress() {
            println!("{text}");
        }
        if let Some(share) = &mut share
            && share.poll()
        {
            println!("  Internet:      {}", share.public_text());
        }
        if let Some(result) = pending.poll() {
            return Ok(match result {
                Ok(Some(players)) => Setup::Ready(Box::new(players)),
                Ok(None) => Setup::Cancelled,
                Err(message) => Setup::Failed(message),
            });
        }
        match keyboard.line_within(POLL_INTERVAL) {
            Ok(None) => {}
            Ok(Some(line)) if early && line.eq_ignore_ascii_case("s") => {
                pending.start_now();
                println!("Starting; the computer plays for whoever is missing.");
            }
            Ok(Some(_)) => {
                pending.cancel();
                println!("Cancelled.");
                return Ok(Setup::Cancelled);
            }
            Err(InputClosed) => return Ok(Setup::InputClosed),
        }
    }
}

/// Play until the game ends or the player leaves. Returns the result text, or `None` if input
/// ended.
fn play(players: &mut Table, keyboard: &Keyboard) -> CliResult<Option<String>> {
    let mut model = Model::default();
    let mut shown_seq = 0;
    let mut prompted_seq = 0;
    let mut asked = None;
    let max = usize::from(BOARD_SIZE) * usize::from(BOARD_SIZE);
    if players.is_local() {
        println!(
            "Type 'u' to take back a move, 'r' to play it again, 'p' to pause or go on, 's' to \
             save, 'x' or 'o' to change who plays that mark, 'q' to leave the game."
        );
    } else {
        println!(
            "Type 'u' to ask to take back your move, 'r' to play it again, 'p' to ask for a \
             pause, 's' to ask to save and stop, 'q' to leave the game."
        );
    }

    loop {
        model.poll(players);
        if model.seq() != shown_seq {
            shown_seq = model.seq();
            render(&model);
        }
        if let Some(message) = model.take_message() {
            println!("{message}");
            prompted_seq = 0;
        }
        if let Some(id) = model.request(players)
            && asked != Some(id)
        {
            asked = Some(id);
            println!("Type 'y' to agree or 'n' to refuse.");
        }
        if model.is_over() {
            if model.outcome().is_some() {
                players.forget_ticket();
            }
            let result = model.status_line(players);
            println!("{result}");
            return Ok(Some(result));
        }
        if let Some(handle) = model.active_seat(players)
            && prompted_seq != model.seq()
            && !model.is_paused()
        {
            prompt(&format!(
                "Player {}'s move (1-{max}, q = leave): ",
                handle.seat()
            ))?;
            prompted_seq = model.seq();
        }

        let line = match keyboard.line_within(POLL_INTERVAL) {
            Ok(Some(line)) => line,
            Ok(None) => continue,
            Err(InputClosed) => return Ok(None),
        };
        match command(players, &mut model, &line, keyboard)? {
            Command::Handled => {
                prompted_seq = 0;
                continue;
            }
            Command::Leave(result) => return Ok(Some(result)),
            Command::Closed => return Ok(None),
            Command::Move => {}
        }
        if model.is_paused() {
            println!("The game is paused ('p' goes on).");
            continue;
        }
        let Some(handle) = model.active_seat(players) else {
            println!("Not your turn. (q = leave)");
            continue;
        };
        if let Some(cell) = line
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .and_then(Cell::from_index)
        {
            // A closed session shows up as the game ending on the next poll.
            let _ = handle.submit(cell);
        } else {
            println!("Please enter a number between 1 and {max}.");
            prompted_seq = 0;
        }
    }
}

/// What a typed line was.
enum Command {
    /// A command, carried out.
    Handled,
    /// The player left the game, with this result.
    Leave(String),
    /// Input ended.
    Closed,
    /// Not a command: maybe a move.
    Move,
}

/// Carry out `line` if it is a command.
fn command(
    players: &mut Table,
    model: &mut Model,
    line: &str,
    keyboard: &Keyboard,
) -> CliResult<Command> {
    let local = players.is_local();
    let key = line.to_ascii_lowercase();
    let message = match key.as_str() {
        "q" => return Ok(Command::Leave(leave(players))),
        "u" => players.undo(),
        "r" => players.redo(),
        "p" if local => {
            players.set_paused(!model.is_paused());
            None
        }
        "p" => players.ask(if model.is_paused() {
            Ask::Resume
        } else {
            Ask::Pause
        }),
        "s" if local => {
            if !save(players, model.is_paused(), keyboard)? {
                return Ok(Command::Closed);
            }
            None
        }
        "s" => players.ask(Ask::Stop),
        "y" | "n" => match model.take_request(players) {
            Some(id) => {
                players.answer(id, key == "y");
                None
            }
            None => Some("Nobody is asking anything.".to_owned()),
        },
        "x" | "o" if local => {
            let mark = if key == "x" { Mark::X } else { Mark::O };
            players.hand_over(mark)
        }
        _ => return Ok(Command::Move),
    };
    if let Some(message) = message {
        model.show(message);
    }
    Ok(Command::Handled)
}

/// The player leaves the game: say how to pick it up again, if it can be.
fn leave(players: &Table) -> String {
    if let Some(hint) = players.leave() {
        println!("{hint}");
    }
    LEFT_GAME.to_owned()
}

/// Ask for a name and save the game (paused meanwhile). `false` if input ended.
fn save(players: &Table, paused: bool, keyboard: &Keyboard) -> CliResult<bool> {
    if !paused {
        players.set_paused(true);
    }
    let suggested = players.save_name();
    prompt(&format!("Save as (Enter: \"{suggested}\"): "))?;
    let Some(line) = keyboard.line() else {
        return Ok(false);
    };
    let name = if line.is_empty() { suggested } else { line };
    println!("{}", players.save(&name));
    if !paused {
        players.set_paused(false);
    }
    Ok(true)
}

fn render(model: &Model) {
    let size = usize::from(BOARD_SIZE);
    let rows: Vec<String> = (0..BOARD_SIZE)
        .map(|row| {
            let cells: Vec<String> = (0..BOARD_SIZE)
                .map(|col| {
                    let cell = Cell::new(row, col);
                    model.mark_at(cell).map_or_else(
                        || {
                            cell.index()
                                .map_or_else(|| "?".to_owned(), |i| (i + 1).to_string())
                        },
                        |mark| mark.to_string(),
                    )
                })
                .collect();
            format!(" {} ", cells.join(" | "))
        })
        .collect();
    let separator = format!("\n{}\n", "-".repeat(size * 4 - 1));
    println!("\n{}\n", rows.join(&separator));
    if let Some(clock) = model.clock_line() {
        // A terminal prompt cannot tick; the time left is shown at each move.
        println!("Clock: {clock}\n");
    }
}
