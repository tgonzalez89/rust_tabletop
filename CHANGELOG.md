# Changelog

Notable changes to this project are recorded here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and versions follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `tabletop-core`: `Game` trait, transactional `Engine`, seeded `GameRng`, and `Replay`.
- `tabletop-session`: threaded session with per-seat handles, AI driver, and observers.
- `tabletop-net`: host-authoritative TCP play using length-prefixed JSON frames.
- `tic-tac-toe`: rules and a rule-based hard AI.
- `tic-tac-toe` binary: local and network modes, CLI and Bevy front ends.
- Menus in both front ends (shared menu model); `--ui` is the only command-line option.
- `Session::stop`, client `Disconnect`, and `host::accept_until`, so leaving a game or
  cancelling a wait cleans up threads and connections.
- `tabletop-core`: seats depend on the configuration (`Game::seats(&config)`); audiences for
  groups of seats (`Audience::Seats`, `Audience::AllExceptSeats`); `Game::on_leave`.
- `tabletop-core`: game time (`Ctx { rng, now }`), `Game::deadline`/`on_timeout`, and
  `Engine::advance`; timeouts and leaves are recorded in replays.
- `tabletop-core::clock`: `ChessClock`, `Timer`, and a fair, timed `ResponseWindow`.
- `tabletop-session`: the session fires deadlines itself; `SessionControl` (stop, leave);
  updates carry their game time (`Update::State::at`).
- `tabletop-net`: N-player lobby (`host::gather`, `Guest`, `client::join_with` with lobby
  progress and cancelling). Protocol version 2.
- `tabletop-menu`: the menu model, moved out of the app, plus a terminal renderer.
- Tic-Tac-Toe: optional chess clock (menu option, live in the window); a player who leaves
  forfeits; the result says how the game was won.
- `tabletop-net`: heartbeat (`NetConfig::heartbeat`; the host pings, three missed pings mean
  the connection is lost), reconnection to the same seat within a grace period
  (`NetConfig::reconnect`, `host::Rejoins`, `host::serve_rejoins`; the client reconnects on
  its own), an explicit goodbye so leaving skips the grace, `host::listen`, and
  `Disconnect::interrupt` for tests. Protocol version 3.
- `tabletop-session`: seats are not sent updates that tell them nothing new.
- `tabletop-net`: `Encoding::Patch` sends state updates as compact structural diffs
  (`tabletop_net::diff`) after the first full one; clients rebuild full updates. Protocol
  version 4. Counterplay's app uses it.
- `tabletop-core::choice`: `ActionTree` (actions built one choice at a time), `ChoicePath`,
  `Flat` (one-level tree over `LegalActions`) and `all_actions`.
- Counterplay: actions as a tree (a Gift takes three steps in the terminal, `b` goes back).
- Both apps: pings every 5 s and a 30-second reconnection grace in network games.
- `counterplay` and `counterplay-cli`: a 2-5 player card game with private hands, gifts seen
  only by the two players, per-turn timers, timed Cancel response windows, a simple AI, and
  terminal play against the computer or over the network.
- `tabletop-testkit`: generic conformance checks (`random_play`, `network_play`,
  `check_tree`, with `legal`/`walked` to list a view's actions); both games run them.
- `tabletop-menu`: unit tests for the menu model and the terminal renderer.
- `tabletop-core`: `Replay` is serializable (for `NetGame`s).
- `tabletop-session`: pausing (`SessionControl::pause`/`unpause`; game time stands still,
  actions are refused, `SeatStatus::paused`), epochs (`Update::State::epoch`,
  `Submission::epoch`; actions chosen for an older epoch are rejected), session notices
  (`Update::Notice`), `SessionControl::snapshot`, `resume_session`, and
  `spawn_session_with` with `SessionOptions` (start paused, a `Recorder` called after every
  change, for autosaving).
- `tabletop-save`: save files (`SaveFile`: header, seat controllers, replay), a per-user
  save folder per game (`SaveDir`: named saves, local and network autosave slots, `latest`
  for Continue, refusing saves of other games, formats or rules versions), and an
  `autosaver` recorder.
- `tabletop-testkit`: `random_play_saved` also checks that replays survive JSON; both games
  use it.

### Changed

- `Game::new`/`apply` take a `Ctx`; `Engine::submit` takes the game time.
- `SessionStopper` was replaced by `SessionControl`; `host::serve_stream` was replaced by
  `Guest::handshake` + `Guest::start`.
- Hosting waits for the opponent before starting the session, so clocks start together.
- `Game::View` must implement `PartialEq` (to detect unchanged views).
- `host::gather` and `client::join_with` take a `NetConfig`; `Guest::start_with` adds the
  config and reconnection; `Guest::start`'s callback now runs only when the player leaves
  before the session ends.
- `host::listen` keeps retrying a busy port for 8 s (was 2 s).
- Protocol version 5: `ClientMsg::Submit` carries the epoch; `Update` has a `Notice` variant.
- `FrameWriter::get_ref`.

### Fixed

- `tabletop-net`: the host pings on schedule even while updates flow; a quiet client (one
  that was not acting) was dropped as silent in busy games.
- `tabletop-net`: a player who lost the connection and comes back within 5 s after the game
  ended is shown the final state (then `Bye`); before, it was never delivered.
- `tabletop-net`: after the final update the host closes only its sending side, so the
  final update and `Bye` are not lost to a connection reset (Windows).
- `tabletop-net`: writes time out after 10 s on both sides, so a peer that stops reading
  cannot hang a relay or the client.
- `tabletop-net`: handshakes have a 10 s limit in total (not per read), run on their own
  threads (at most 8 at once), and `gather`/`serve_rejoins` no longer wait for them, so a
  slow or stalled connection holds up nobody. A lobby that filled up tells late arrivals
  the game is full; a seat that is no longer available refuses reconnections queued for it.
- `tabletop-net`: the client drops states it already has (by `seq`), so a reconnection does
  not repeat one; events of states missed while disconnected are lost (documented).
- `tabletop-session`: a game whose deadline stays in the past after it fires no longer
  makes the session spin; it waits for input until the deadline changes.
- `tabletop-session`: an AI retries a rejected action at most three times per state, and
  does not act while the game is paused.
