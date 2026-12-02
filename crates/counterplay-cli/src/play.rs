//! The game screen: narrate events, show your hand and choices, count timers down.

use std::time::Duration;

use counterplay::{Action, Counterplay, Event, Player, Step, View};
use tabletop_core::choice::{Choice, ChoicePath, Picked};
use tabletop_menu::cli::{InputClosed, Keyboard, prompt};
use tabletop_session::{Ask, Notice, SeatHandle};
use tabletop_table::{Happening, Model};

use crate::setup::Table;
use tabletop_table::LEFT_GAME;

const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Play until the game ends or the player leaves. Returns the result text, or `None` if input
/// ended.
pub(crate) fn play(table: &Table, keyboard: &Keyboard) -> std::io::Result<Option<String>> {
    let Some(me) = table.me().map(SeatHandle::seat) else {
        return Ok(Some("Your seat is missing.".to_owned()));
    };
    println!(
        "\nYou are {me}. Type the number of a choice; 'b' goes back a step, 'q' leaves the game."
    );
    if table.is_local() {
        println!(
            "'u' takes back your move, 'r' plays it again, 'p' pauses or goes on, 's' saves \
             the game."
        );
    } else {
        println!(
            "'u' asks to take back your move, 'r' plays it again, 'p' asks for a pause, 's' \
             asks to save and stop, 'y' or 'n' answers the others' requests."
        );
    }
    let mut model = Model::default();
    let mut prompted = 0;
    let mut warned = false;
    // The choices made so far towards an action (for example a Gift's card and receiver).
    let mut path: ChoicePath<Step> = ChoicePath::new();
    let mut path_seq = 0;

    loop {
        if let Some(result) = narrate(table, &mut model, &mut prompted, me) {
            return Ok(Some(result));
        }

        // A new state starts the choice over.
        if model.seq() != path_seq {
            path.reset();
            path_seq = model.seq();
        }
        let choices = my_turn(&model).map_or_default(|view| path.options(view));
        if let Some(view) = my_turn(&model)
            && !model.is_paused()
        {
            let left = model.time_left().map(|left| left.as_secs());
            if prompted != model.seq() {
                show(view, &choices, path.steps());
                let time = left.map_or_else(String::new, |s| format!(" ({s} s left)"));
                prompt(&format!("Your choice{time}: "))?;
                prompted = model.seq();
                warned = false;
            } else if !warned && left.is_some_and(|s| s < 5) {
                println!("\n  ! Hurry: less than 5 seconds left.");
                prompt("Your choice: ")?;
                warned = true;
            }
        }

        let line = match keyboard.line_within(POLL_INTERVAL) {
            Ok(Some(line)) => line,
            Ok(None) => continue,
            Err(InputClosed) => return Ok(None),
        };
        match command(table, &line, &mut model, keyboard)? {
            Some(Command::Leave(result)) => return Ok(Some(result)),
            Some(Command::Closed) => return Ok(None),
            Some(Command::Handled) => {
                prompted = 0;
                continue;
            }
            None => {}
        }
        if model.is_paused() {
            println!("  The game is paused ('p' goes on).");
            continue;
        }
        if line.eq_ignore_ascii_case("b") {
            if path.back() {
                prompted = 0;
            } else {
                println!("  Nothing to go back to.");
            }
            continue;
        }
        let picked = line
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .zip(my_turn(&model))
            .and_then(|(index, view)| path.pick(view, index));
        match picked {
            Some(Picked::Action(action)) => {
                if let Some(handle) = table.me() {
                    // A closed session shows up as the game ending on the next poll.
                    let _ = handle.submit(action);
                }
            }
            Some(Picked::Deeper) => prompted = 0,
            None if choices.is_empty() => println!("  Not your turn. ('q' leaves the game)"),
            None => {
                println!("  Type a number from 1 to {}.", choices.len());
                prompted = 0;
            }
        }
    }
}

/// The view, if it is this player's turn.
fn my_turn(model: &Model<Counterplay>) -> Option<&View> {
    model
        .view()
        .filter(|_| model.status().is_some_and(|status| status.your_turn))
}

/// What a typed command did.
enum Command {
    /// Carried out.
    Handled,
    /// The player left the game, with this result.
    Leave(String),
    /// Input ended.
    Closed,
}

/// Carry out `line` if it is a command (`None` if it is not).
fn command(
    table: &Table,
    line: &str,
    model: &mut Model<Counterplay>,
    keyboard: &Keyboard,
) -> std::io::Result<Option<Command>> {
    let local = table.is_local();
    let paused = model.is_paused();
    let key = line.to_ascii_lowercase();
    let message = match key.as_str() {
        "q" => return Ok(Some(Command::Leave(leave(table)))),
        "u" => table.undo(),
        "r" => table.redo(),
        "p" if local => {
            table.set_paused(!paused);
            None
        }
        "p" => table.ask(if paused { Ask::Resume } else { Ask::Pause }),
        "s" if local => {
            if !save(table, paused, keyboard)? {
                return Ok(Some(Command::Closed));
            }
            None
        }
        "s" => table.ask(Ask::Stop),
        "y" | "n" => match model.take_request(table) {
            Some(id) => {
                table.answer(id, key == "y");
                None
            }
            None => Some("Nobody is asking anything.".to_owned()),
        },
        _ => return Ok(None),
    };
    if let Some(message) = message {
        println!("  {message}");
    }
    Ok(Some(Command::Handled))
}

/// The player leaves the game: say how to pick it up again, if it can be.
fn leave(table: &Table) -> String {
    if let Some(hint) = table.leave() {
        println!("{hint}");
    }
    LEFT_GAME.to_owned()
}

/// Ask for a name and save the game (paused meanwhile). `false` if input ended.
fn save(table: &Table, paused: bool, keyboard: &Keyboard) -> std::io::Result<bool> {
    if !paused {
        table.set_paused(true);
    }
    let suggested = table.save_name();
    prompt(&format!("Save as (Enter: \"{suggested}\"): "))?;
    let Some(line) = keyboard.line() else {
        return Ok(false);
    };
    let name = if line.is_empty() { suggested } else { line };
    println!("  {}", table.save(&name));
    if !paused {
        table.set_paused(false);
    }
    Ok(true)
}

/// Apply every pending update, narrating events. Returns the result text once the game is
/// over (or the connection is gone).
fn narrate(
    table: &Table,
    model: &mut Model<Counterplay>,
    prompted: &mut u64,
    me: Player,
) -> Option<String> {
    for happening in model.poll(table) {
        match happening {
            Happening::State { events, .. } => {
                for event in &events {
                    if let Some(text) = describe(event, me) {
                        println!("  {text}");
                    }
                }
            }
            Happening::Rejected(error) => {
                println!("  ! {error}");
                *prompted = 0;
            }
            Happening::Notice(notice) => {
                if let Notice::Proposed { by, .. } = &notice
                    && !table.is_mine(*by)
                {
                    println!("  * {notice} Type 'y' to agree or 'n' to refuse.");
                } else {
                    println!("  * {notice}");
                }
                *prompted = 0;
            }
            Happening::Closed => {}
        }
    }
    let text = if let Some(outcome) = model.outcome() {
        table.forget_ticket();
        if outcome.winner == me {
            format!("You win! ({outcome})")
        } else {
            outcome.to_string()
        }
    } else {
        model.ended_text()?
    };
    println!("\n{text}");
    Some(text)
}

fn show(view: &View, choices: &[Choice<Step, Action>], path: &[Step]) {
    if !path.is_empty() {
        let so_far: Vec<String> = path.iter().map(ToString::to_string).collect();
        println!("\n{}", so_far.join(" "));
        for (number, choice) in (1..).zip(choices) {
            println!("  {number}) {}", choice.step());
        }
        println!("  b) back");
        return;
    }
    let table: Vec<String> = view
        .table
        .iter()
        .map(|(p, n)| {
            let name = if *p == view.me {
                "You".to_owned()
            } else {
                p.to_string()
            };
            format!("{name}: {n}")
        })
        .collect();
    println!();
    println!(
        "Lead card: {}   Draw pile: {}   Cards: {}",
        view.lead,
        view.draw_pile,
        table.join(", ")
    );
    let hand: Vec<String> = view.hand.iter().map(ToString::to_string).collect();
    println!("Your hand: {}", hand.join(", "));
    if let Some(window) = &view.window {
        let state = if window.would_happen() {
            "happens"
        } else {
            "is cancelled"
        };
        println!(
            "{} played {} (aimed at {}). Right now it {state}. Cancel or pass?",
            name(window.actor, view.me),
            window.card,
            name(window.target, view.me)
        );
    } else {
        println!("Your turn.");
    }
    for (number, choice) in (1..).zip(choices) {
        println!("  {number}) {}", choice.step());
    }
}

fn name(player: Player, me: Player) -> String {
    if player == me {
        "you".to_owned()
    } else {
        player.to_string()
    }
}

/// A line of narration for `event`, or `None` for events shown elsewhere.
fn describe(event: &Event, me: Player) -> Option<String> {
    let who = |p: Player| {
        if p == me {
            "You".to_owned()
        } else {
            p.to_string()
        }
    };
    Some(match event {
        Event::Dealt(hand) => {
            let cards: Vec<String> = hand.iter().map(ToString::to_string).collect();
            format!("You were dealt: {}", cards.join(", "))
        }
        Event::Played { by, card } => format!("{} played {card}.", who(*by)),
        Event::Drew {
            card: Some(card), ..
        } => format!("You drew {card}."),
        Event::Drew { by, card: None } => format!("{} drew a card.", who(*by)),
        Event::CouldNotDraw(p) => format!("{} could not draw: no cards left.", who(*p)),
        Event::Reshuffled => "The discard pile was shuffled into a new draw pile.".to_owned(),
        Event::TurnTimedOut(p) => format!("{} ran out of time.", who(*p)),
        Event::WindowOpened { order, .. } => {
            let names: Vec<String> = order.iter().map(|p| who(*p)).collect();
            format!("Any Cancels? ({} may answer)", names.join(", "))
        }
        Event::Cancelled(p) => format!("{} played Cancel!", who(*p)),
        Event::Resolved { card, happened } => {
            if *happened {
                format!("{card} takes effect.")
            } else {
                format!("{card} was cancelled.")
            }
        }
        Event::Skipped(p) if *p == me => "You lose a turn.".to_owned(),
        Event::Skipped(p) => format!("{p} loses a turn."),
        Event::Gifted {
            from,
            to,
            card: Some(card),
        } => format!("{} gave {card} to {}.", who(*from), name(*to, me)),
        Event::Gifted {
            from,
            to,
            card: None,
        } => format!("{} gave a card to {}.", who(*from), name(*to, me)),
        Event::Left(p) => format!("{} left the game.", who(*p)),
        Event::GameOver(_) => return None,
    })
}
