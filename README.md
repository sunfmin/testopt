# testopt

Find where a cargo-nextest suite's time goes, and check that a change made
it faster without losing coverage. It works on any nextest workspace and
never writes to it: its state lives in a store outside the workspace.

## Install

```sh
brew install sunfmin/tap/testopt         # macOS, Apple Silicon or Intel
# or, from this checkout: cargo install --locked --path .
cargo install cargo-nextest --locked       # needed by every command
cargo install cargo-llvm-cov --version 0.9.1 --locked   # needed by covers / check
rustup component add llvm-tools            # for the toolchain the target builds with
```

`tmux` is needed only for `--tmux`.

## Use

`testopt --help` is the manual: every command, the one-session
optimization loop, the store and the tmux layout. `testopt status`, in a
target workspace, names the next command. Agents load
`skills/testopt/SKILL.md`.

## What is kept where

- `src/`: the CLI; `src/main.rs` holds its help.
- `docs/adr/`: each design decision, why, and the evidence it rests on.
- `tests/cli.rs`: every command run against `tests/fixture`, a tiny
  workspace with a fast test, one that sleeps in a helper, one that spawns
  processes, two whose coverage nests, and two that take different branch
  arms of one line.
- `packaging/release.sh`: every step of a release; factorium cuts one
  (`[cut]` in `factorium.toml`).

## Develop

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo nextest run          # unit tests, and tests/cli.rs against tests/fixture
```

`./gate.sh`, run on every landing, adds the release script's checks and the
fits; `slimfit check` runs the tests. CI runs the above on Linux and macOS.
