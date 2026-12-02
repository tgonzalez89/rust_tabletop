//! Tic-Tac-Toe executable. Everything is configured from in-game menus; the only argument
//! picks the front end.

mod menu;
mod saves;
mod setup;
mod ui;

use std::process::ExitCode;

use clap::{Parser, ValueEnum};

/// Command-line options.
#[derive(Debug, Parser)]
#[command(version, about = "Tic-Tac-Toe built on the tabletop crates")]
struct Args {
    /// Front end to use.
    #[arg(long, value_enum, default_value_t = UiKind::Cli)]
    ui: UiKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum UiKind {
    /// Text interface in the terminal.
    Cli,
    /// Graphical interface (requires the `bevy` feature).
    Bevy,
}

fn main() -> ExitCode {
    let result = match Args::parse().ui {
        UiKind::Cli => ui::cli::run(),
        UiKind::Bevy => ui::run_bevy(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
