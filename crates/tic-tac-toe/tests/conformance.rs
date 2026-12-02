//! Tic-Tac-Toe against the generic conformance checks.

use std::time::Duration;

use tabletop_net::Encoding;
use tabletop_testkit::{Failure, NetPlan, Plan, legal, network_play, random_play_saved};
use tic_tac_toe::{ClockConfig, Config, Mark, TicTacToe};

fn configs() -> [Config; 3] {
    let clock = |initial, increment| {
        Some(ClockConfig {
            initial: Duration::from_millis(initial),
            increment: Duration::from_millis(increment),
        })
    };
    [
        Config::default(),
        Config {
            first: Mark::O,
            clock: clock(3000, 500),
        },
        // Tight clocks, so flags fall often.
        Config {
            first: Mark::X,
            clock: clock(400, 0),
        },
    ]
}

#[test]
fn random_games_follow_the_rules() -> Result<(), Failure> {
    for config in configs() {
        let summary =
            random_play_saved::<TicTacToe>(&config, legal::<TicTacToe>, &Plan::default())?;
        assert_eq!(summary.games, 200);
        assert!(summary.finished > 150, "{config:?}: {summary:?}");
        assert!(summary.leaves > 0, "{config:?}: {summary:?}");
        if config.clock.is_some() {
            assert!(summary.timeouts > 0, "{config:?}: {summary:?}");
        }
    }
    Ok(())
}

#[test]
fn random_network_games_match_the_host() -> Result<(), Failure> {
    for encoding in [Encoding::Full, Encoding::Patch] {
        let plan = NetPlan {
            encoding,
            interrupt_percent: 40,
            ..NetPlan::default()
        };
        let summary = network_play::<TicTacToe>(&Config::default(), legal::<TicTacToe>, &plan)?;
        assert_eq!(summary.finished, plan.games, "{summary:?}");
        assert!(summary.interrupts > 0, "{summary:?}");
    }
    Ok(())
}
