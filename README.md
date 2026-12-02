# rust_tabletop

Tic-Tac-Toe and Counterplay, built on a small, reusable architecture for turn-based tabletop
games. Tic-Tac-Toe supports local and network play, has CLI and Bevy front ends, offers easy
and hard AI opponents and an optional chess clock. Counterplay is a 2-5 player card game with
hidden hands, per-turn timers and timed response windows, played in the terminal.

The games are deliberately simple. The point is the generic `tabletop-*` crates, which will
move to their own repository and be reused by bigger games.

## Crates

```text
crates/tabletop-core      Game trait, transactional Engine, game time, clocks, seeded RNG, Replay
crates/tabletop-session   Threaded session (runs timers), SeatHandle per seat, AI driver
crates/tabletop-net       Host-authoritative TCP play: lobby, heartbeat, reconnection
crates/tabletop-menu      Menu model shared by front ends, plus a terminal renderer
crates/tabletop-save      Saved games: save files, named saves, autosave, Continue
crates/tabletop-testkit   Conformance checks for any game: random play, replays, network play
crates/tic-tac-toe        The rules (with optional chess clock), plus the hard AI
crates/tic-tac-toe-app    The `tic-tac-toe` binary: menus, setup, CLI and Bevy front ends
crates/counterplay        Counterplay rules (2-5 players, Cancel windows), plus a simple AI
crates/counterplay-cli    The `counterplay` binary: terminal play, hosting and joining
```

How the pieces fit together:

- **Rules** (`tic-tac-toe`) are pure. They implement `tabletop_core::Game` and never touch
  threads, I/O or UI.
- The **engine** validates and applies actions on a copy of the state, so a rejected action
  has no effect. It also records a replay.
- The **session** runs the engine on its own thread. Each seat gets a `SeatHandle` that
  receives updates and submits actions. A human front end, an AI, or a network connection
  can drive a handle, and the session cannot tell them apart.
- In **network** play the host runs the only session. The client's `SeatHandle` is backed by
  a TCP connection, and the host validates every move.
- The **menus** are a shared model (`tabletop-menu`): screens are data, built from the
  current settings, and navigation is a small state machine. Front ends only draw the current
  screen and turn key presses or clicks into menu inputs.

What the core supports, beyond plain turns:

- **Seats from the configuration**: `Game::seats(&config)` (Counterplay has 2-5).
- **Audiences**: each event goes to everyone, one seat, a group of seats, or everyone except
  some (`Audience::Seats`, `Audience::AllExceptSeats`); a Counterplay gift is shown only to
  the two players involved.
- **Leaving**: `Game::on_leave` decides what happens when a seat leaves or disconnects
  (Tic-Tac-Toe: forfeit; Counterplay: the hand is discarded and the others play on).
- **Game time and clocks**: every input carries the game time (`Ctx::now`). A game reports
  its next `deadline()` and reacts in `on_timeout`; the session fires timeouts itself and they
  are recorded in the replay, so replays stay exact. `tabletop_core::clock` provides a
  `ChessClock`, a simple `Timer` (per turn, phase or step) and a `ResponseWindow`.
- **Fair response windows**: when several players respond at once (a Cancel in
  Counterplay), the winner is decided by priority order, not by who was faster on the
  network. A window closes when everyone answered, when the result is certain, or when its
  time runs out (silence is a pass).
- **Lobby**: `host::gather` waits for N players (each waiting client is told how many have
  joined) before the session, and so any clock, starts.
- **Heartbeat and reconnection** (`NetConfig`, chosen by the app): the host pings every
  client, and either side treats three missed pings as a lost connection. A lost player's seat
  waits for them for a grace period (their clock keeps running) while the client reconnects on
  its own with a secret ticket; the seat handle stays the same, so front ends only see a
  pause. Leaving on purpose skips the grace period. Both apps use pings every 5 s and a
  30-second grace.
- **Only what changed**: the session does not send a seat an update that tells it nothing
  new (same view and status, no events for it). Over the network, the host can also send each
  update as a patch against the previous one (`Encoding::Patch` in `NetConfig`; default
  `Encoding::Full`); clients rebuild full updates, so front ends do not notice. Counterplay
  uses patches (about 40% smaller updates); Tic-Tac-Toe's updates are tiny, so it sends them
  in full.
- **Actions in steps**: a view can offer its actions as a tree (`choice::ActionTree`), so
  front ends ask one question at a time ("play Gift" → "give which card" → "to whom") and can
  go back a step. The engine still receives one complete action. Games with only a flat
  `LegalActions` list work through `choice::Flat`.
- **Pause, save and resume**: a session can be paused (game time stands still, actions are
  refused). A save is the game's replay plus the game time it stopped at; loading replays
  it, checking every move again, and the session goes on from there (`resume_session`).
  `tabletop-save` keeps named saves and an autosave per game in the per-user data folder.
  Every state carries an epoch, which goes up when the game is set back or goes on after a
  pause, so an action chosen for an older state is rejected rather than misapplied.

Testing a game: `tabletop-testkit` runs generic checks that both games use in their
`tests/conformance.rs`. `random_play` plays hundreds of random games on the engine with
simulated time (timers fire, players leave). Every offered action must be accepted, the game
must never stall, and each replay must rebuild every seat's view. `network_play` plays random
games with every seat on a loopback client (Full or Patch encoding, slow players, dropped
connections that reconnect). Every client must end with the host's view of its seat.

## Usage

```text
cargo run --release -p tic-tac-toe-app              # terminal
cargo run --release -p tic-tac-toe-app -- --ui bevy # window
```

`--ui cli|bevy` is the only option; everything else is chosen in the menus:

```text
Main menu
├── Play locally   Player X / Player O (Human, Easy AI, Hard AI) · Start
├── Play online
│   ├── Host a game   Your player · Port · Start hosting (waits for the opponent; cancellable)
│   └── Join a game   Your player · Address · Port · Connect
├── Options        First player · Chess clock · AI speed · Seed (a number, or "random")
└── Quit
After a game:      Play again · Main menu · Quit
```

In the terminal, type the number of an item (`b` goes back, `q` leaves a game). In the window,
click the items; `Esc` goes back. Text values are checked when entered (Enter or clicking
elsewhere in the window); an invalid value is rejected and the previous one kept. The default
port is 47321. When hosting, the seats are assigned at random. A player who leaves forfeits
the game.

With a chess clock, each player has a time bank that only runs on their turn (some settings
add a few seconds after each move); running out loses the game. The clocks tick in the window
and are shown after each move in the terminal.

While hosting, the game shows this computer's local network address and its internet address
(looked up from a public "what is my IP" service, `api.ipify.org` or `icanhazip.com`), with
Copy buttons in the window. The internet address is set by your provider and can change; to
be reachable from outside your network, forward the port on your router and allow the game
through the firewall.

The Bevy front end is behind the default `bevy` feature. To build only the CLI, use
`cargo build --no-default-features`.

### Counterplay

```text
cargo run --release -p counterplay-cli
```

Match the lead card's colour or face, or draw; the first to empty their hand wins. Skip makes
the next player lose a turn; Gift gives one of your cards to a player of your choice (only the
two of you see which). Either can be answered with a Cancel, and a Cancel can be cancelled by
another Cancel, and so on: an odd number of Cancels undoes the effect. You can also discard a
Cancel on your own turn.

In the terminal, a Gift is chosen in steps (which card to give, then to whom); `b` goes back a
step.

The menus offer a game against the computer, hosting (wait for 1-4 remote players; computer
players take the other seats) and joining, plus options for the number of players, hand size,
turn timer (running out draws a card) and the time to answer with a Cancel. The default port
is 47322.

## Development Setup

Install [rustup](https://rustup.rs/). Windows needs Visual Studio Build Tools with
**Desktop development with C++** and a Windows SDK. `rustup show` installs the toolchain
pinned in [rust-toolchain.toml](rust-toolchain.toml).

On Linux, the Bevy front end needs a few system libraries (Debian/Ubuntu package names):
`sudo apt install pkg-config libwayland-dev libxkbcommon-dev libudev-dev libasound2-dev`.
Everything else builds without them, for example
`cargo test --workspace --exclude tic-tac-toe-app` and
`cargo test -p tic-tac-toe-app --no-default-features`.

For the git hooks, install [pre-commit](https://pre-commit.com/#installation) and run
`pre-commit install --install-hooks`.

## Checks

```text
cargo fmt --all -- --check
cargo lint
cargo test-all
```

The aliases live in [.cargo/config.toml](.cargo/config.toml). Lints are strict and set
workspace-wide in [Cargo.toml](Cargo.toml). Exceptions use
`#[expect(clippy::lint_name, reason = "...")]`. `clippy::multiple_crate_versions` is
allowed because Bevy's dependency tree contains duplicates this project can't control.

## License

See [LICENSE](LICENSE).
