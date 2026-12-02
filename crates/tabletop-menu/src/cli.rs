//! Terminal helpers: a non-blocking keyboard and a numbered-list renderer for [`Menu`]s.

use std::io::{self, BufRead, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use crate::{ItemKind, Menu, MenuInput, MenuSpec};

/// Lines typed by the user, read on a background thread so a game loop never blocks on the
/// keyboard while other players (or timers) move.
#[derive(Debug)]
pub struct Keyboard(Receiver<String>);

/// Input has ended (end of file, or the terminal closed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputClosed;

impl Keyboard {
    /// Start reading standard input.
    #[must_use]
    pub fn spawn() -> Self {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for line in io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if tx.send(line.trim().to_owned()).is_err() {
                    break;
                }
            }
        });
        Self(rx)
    }

    /// A keyboard that types `lines`, then reports input as ended.
    #[cfg(test)]
    fn scripted(lines: &[&str]) -> Self {
        let (tx, rx) = mpsc::channel();
        for line in lines {
            let _ = tx.send((*line).to_owned());
        }
        Self(rx)
    }

    /// Wait for the next line; `None` once input has ended.
    #[must_use]
    pub fn line(&self) -> Option<String> {
        self.0.recv().ok()
    }

    /// The next line if one arrives within `timeout`.
    ///
    /// # Errors
    ///
    /// Returns [`InputClosed`] once input has ended.
    pub fn line_within(&self, timeout: Duration) -> Result<Option<String>, InputClosed> {
        match self.0.recv_timeout(timeout) {
            Ok(line) => Ok(Some(line)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(InputClosed),
        }
    }
}

/// Print `text` without a newline and flush it.
///
/// # Errors
///
/// Returns an error if standard output fails.
pub fn prompt(text: &str) -> io::Result<()> {
    print!("{text}");
    io::stdout().flush()
}

/// Show `menu`'s screens as numbered lists until an action is chosen. `None` if input ended.
///
/// Choices ask for an option number; text fields ask for a value (Enter keeps the current
/// one); `b` goes back.
///
/// # Errors
///
/// Returns an error if standard output fails.
pub fn run_menu<M: MenuSpec>(
    menu: &mut Menu<M>,
    keyboard: &Keyboard,
) -> io::Result<Option<M::Action>> {
    loop {
        let items = menu.items();
        println!("\n== {} ==", menu.title());
        for (number, item) in (1..).zip(&items) {
            match &item.kind {
                ItemKind::Choice {
                    options, selected, ..
                } => {
                    let value = options.get(*selected).map_or("?", String::as_str);
                    println!("  {number}) {}: {value}", item.label);
                }
                ItemKind::Text { value, .. } => {
                    println!("  {number}) {}: {value}", item.label);
                }
                _ => println!("  {number}) {}", item.label),
            }
        }
        if let Some(message) = menu.message() {
            println!("  ! {message}");
        }
        prompt(&format!("Choose 1-{} (b = back): ", items.len()))?;
        let Some(line) = keyboard.line() else {
            return Ok(None);
        };
        if line.eq_ignore_ascii_case("b") {
            menu.handle(MenuInput::Back);
            continue;
        }
        let Some(index) = line.parse::<usize>().ok().and_then(|n| n.checked_sub(1)) else {
            menu.set_message(Some(format!("Type a number from 1 to {}.", items.len())));
            continue;
        };
        let input = match items.get(index).map(|item| (&item.label, &item.kind)) {
            Some((label, ItemKind::Choice { options, .. })) => {
                match ask_option(label, options, keyboard)? {
                    Answer::Picked(option) => MenuInput::Choose {
                        item: index,
                        option,
                    },
                    Answer::Keep => continue,
                    Answer::InputClosed => return Ok(None),
                }
            }
            Some((label, ItemKind::Text { value, .. })) => {
                prompt(&format!("{label} [{value}] (Enter keeps it): "))?;
                let Some(text) = keyboard.line() else {
                    return Ok(None);
                };
                if text.is_empty() {
                    menu.set_message(None);
                    continue;
                }
                MenuInput::SetText {
                    item: index,
                    value: text,
                }
            }
            _ => MenuInput::Activate(index),
        };
        if let Some(action) = menu.handle(input) {
            return Ok(Some(action));
        }
    }
}

/// The reply to [`ask_option`].
enum Answer {
    Picked(usize),
    Keep,
    InputClosed,
}

/// Ask which option to pick; anything that is not a valid number keeps the current one.
fn ask_option(label: &str, options: &[String], keyboard: &Keyboard) -> io::Result<Answer> {
    let list: Vec<String> = (1..)
        .zip(options)
        .map(|(n, option)| format!("{n}) {option}"))
        .collect();
    prompt(&format!("{label}: {} : ", list.join("  ")))?;
    let Some(line) = keyboard.line() else {
        return Ok(Answer::InputClosed);
    };
    let choice = line
        .parse::<usize>()
        .ok()
        .and_then(|n| n.checked_sub(1))
        .filter(|&i| i < options.len());
    Ok(choice.map_or(Answer::Keep, Answer::Picked))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{Act, Screen, menu};

    #[test]
    fn options_text_and_navigation_by_number() -> io::Result<()> {
        let mut menu = menu();
        let keyboard = Keyboard::scripted(&[
            "2", // Options
            "1",
            "3", // Mode: hard
            "1",
            "x", // Mode: not a number, kept
            "2",
            "", // Name: Enter keeps it
            "2",
            "Ada", // Name
            "2",
            "far too long", // Name: rejected
            "7",            // not an item
            "zz",           // not a number
            "b",            // back home
            "1",            // Start
        ]);
        assert_eq!(run_menu(&mut menu, &keyboard)?, Some(Act::Start));
        assert_eq!(menu.spec().mode, 2);
        assert_eq!(menu.spec().name, "Ada");
        assert_eq!(menu.screen(), Screen::Home);
        Ok(())
    }

    #[test]
    fn ended_input_ends_the_menu() -> io::Result<()> {
        for script in [&[][..], &["2", "1"], &["2", "2"]] {
            let mut menu = menu();
            assert_eq!(run_menu(&mut menu, &Keyboard::scripted(script))?, None);
        }
        Ok(())
    }

    #[test]
    fn lines_within_a_timeout() {
        let keyboard = Keyboard::scripted(&["a"]);
        assert_eq!(
            keyboard.line_within(Duration::from_millis(10)),
            Ok(Some("a".to_owned()))
        );
        assert_eq!(
            keyboard.line_within(Duration::from_millis(10)),
            Err(InputClosed)
        );
    }
}
