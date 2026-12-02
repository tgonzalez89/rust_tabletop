//! Counterplay against the generic conformance checks.

use std::time::Duration;

use counterplay::{Config, Counterplay};
use tabletop_net::Encoding;
use tabletop_testkit::{
    Failure, NetPlan, Plan, legal, network_play, random_play, random_play_saved, walked,
};

fn config(players: u8, timed: bool) -> Config {
    Config {
        players,
        hand_size: 5,
        turn_time: timed.then_some(Duration::from_secs(10)),
        response_time: timed.then_some(Duration::from_secs(2)),
    }
}

#[test]
fn random_games_follow_the_rules() -> Result<(), Failure> {
    for players in 2..=5 {
        for timed in [true, false] {
            let config = config(players, timed);
            let plan = Plan {
                games: 100,
                ..Plan::default()
            };
            // Actions as a front end builds them, one choice at a time.
            let summary = random_play_saved::<Counterplay>(&config, walked::<Counterplay>, &plan)?;
            assert!(summary.finished > 90, "{config:?}: {summary:?}");
            assert!(summary.leaves > 0, "{config:?}: {summary:?}");
            if timed {
                assert!(summary.timeouts > 0, "{config:?}: {summary:?}");
            }
        }
    }
    // The flat list too.
    random_play::<Counterplay>(&config(3, true), legal::<Counterplay>, &Plan::default())?;
    Ok(())
}

#[test]
fn random_network_games_match_the_host() -> Result<(), Failure> {
    for encoding in [Encoding::Full, Encoding::Patch] {
        let plan = NetPlan {
            encoding,
            games: 2,
            interrupt_percent: 1,
            ..NetPlan::default()
        };
        let config = Config {
            response_time: Some(Duration::from_millis(100)),
            ..config(3, true)
        };
        let summary = network_play::<Counterplay>(&config, walked::<Counterplay>, &plan)?;
        assert_eq!(summary.finished, plan.games, "{summary:?}");
        assert!(summary.interrupts > 0, "{summary:?}");
    }
    Ok(())
}
