# rust_tabletop

A reusable Rust engine for turn-based tabletop games, with two example games built on it.

A game implements one trait (`tabletop_core::Game`). The engine provides everything around the
rules: seats played by humans, AIs or remote players, network play, hidden information, game
clocks, saves and menus.

## Crates

| Crate | What it does |
|---|---|
| `tabletop-core` | `Game` trait, transactional engine, game time and clocks, seeded RNG, replays |
| `tabletop-session` | Runs a game on its own thread; one handle per seat; AI driver |
| `tabletop-net` | Host-authoritative TCP play: lobby, heartbeat, reconnection |
| `tabletop-save` | Save files, named saves, autosave |
| `tabletop-table` | Front-end view model and game setup (local, hosted, joined) |
| `tabletop-menu` | Menu model shared by front ends, plus a terminal renderer |
| `tabletop-testkit` | Conformance checks for any game (random play, replays, network play) |
| `tic-tac-toe`, `tic-tac-toe-app` | Example: 2 players, chess clock; terminal and Bevy front ends |
| `counterplay`, `counterplay-cli` | Example: card game for 2-5 players with hidden hands; terminal |

## Run the examples

```sh
cargo run --release -p tic-tac-toe-app              # terminal
cargo run --release -p tic-tac-toe-app -- --ui bevy # window
cargo run --release -p counterplay-cli
```

Everything else is chosen in the menus. The Bevy front end is behind the default `bevy`
feature: `cargo build --no-default-features` builds only the terminal version.

## Use it in another repo

Depend on the crates through git:

```toml
[workspace.dependencies]
tabletop-core = { git = "https://github.com/tgonzalez89/rust_tabletop" }
```

To work on the engine and a game together, point the dependency at a local checkout in the
game's `.cargo/config.toml`:

```toml
[patch."https://github.com/tgonzalez89/rust_tabletop"]
tabletop-core = { path = "../rust_tabletop/crates/tabletop-core" }
```

## Development

- Install [rustup](https://rustup.rs/); `rustup show` installs the toolchain pinned in
  [rust-toolchain.toml](rust-toolchain.toml). On Windows you also need Visual Studio Build
  Tools ("Desktop development with C++").
- On Linux, the Bevy front end needs system libraries (Debian/Ubuntu):
  `sudo apt install pkg-config libwayland-dev libxkbcommon-dev libudev-dev libasound2-dev`.
- Git hooks: install [pre-commit](https://pre-commit.com/) (for example
  `uv tool install pre-commit`), then run `pre-commit install --install-hooks`.

Checks:

```sh
cargo fmt --all --check
cargo lint
cargo test-all
```

Lints are strict and set workspace-wide in [Cargo.toml](Cargo.toml). Exceptions use
`#[expect(clippy::lint_name, reason = "...")]`.

## License

[MIT](LICENSE)
