# Contributing to Kanso

Thank you for helping. You can help without writing code: a good game report or bug report with logs is often the
fastest way to get a game fixed.

## Report a game or a bug

- **How far does a game get?** Open a [game report](https://github.com/v0lumehi/kanso/issues/new?template=game_report.yml).
  The current list is in [docs/compatibility.md](docs/compatibility.md).
- **A crash, freeze or wrong picture?** Open a [bug report](https://github.com/v0lumehi/kanso/issues/new?template=bug_report.yml)
  and attach the log bundle. To make it, connect the Switch 2 over USB, open Kanso Companion and press
  **Report Issue**. Companion writes `kanso-bug-report-<time>.zip` and opens the issue form for you.

Never attach game files, keys (`prod.keys`), firmware or save data. We cannot help with getting games. Dump your own.

## Bring up a game

[docs/bring-up.md](docs/bring-up.md) shows the full loop: build the loader, push it over USB, run the game, read the
logs, turn on one diagnostic flag, measure, and change one thing at a time. Read
[docs/architecture.md](docs/architecture.md) first if you want to change the runtime.

## Rules for code

- **Rust only.** The repository holds no C, Python or assembly files. `cargo run -p xtask -- check` checks this and
  the other rules below.
- **Measure before you change the runtime.** A crash or a freeze gets a measurement first (a log line, a trace flag,
  the dense watchdog). A guess at a fix is not enough.
- **A confirmed fix gets a host test that fails without it.** Run it once without the fix to see that it fails.
- **The title layer is thin.** `crates/kanso-titles` holds per-game settings with evidence for each one. It is not a
  place for workarounds of core bugs: fix the core instead. Code outside `kanso-titles` must not branch on a title ID
  or an engine family.
- **Locks have ranks.** Take them in rising rank order, and do not allocate memory while you hold a table lock.
  [docs/architecture.md](docs/architecture.md) lists the ranks.
- **Pure crates** (contract and domain crates) have at most 600 lines per file and no `unwrap`, `expect` or `panic!`
  outside tests.
- **English** in code, comments, commit messages and docs. Plain and short sentences.
- Format with `cargo fmt` (max width 120, see `rustfmt.toml`).

## Before you open a pull request

```sh
cargo fmt
cargo run -p xtask -- check
cargo test -p kanso-loader --lib
cargo test --manifest-path companion/Cargo.toml -p kanso-sync
./scripts/build-switch2.sh
```

Test the change on a Switch 2 if it touches the menu or the loader, and say in the pull request which game and which
run you tested it with. A pull request that changes how a game behaves needs the log lines before and after.

## Commit messages

One change per commit. The first line names the part (`Loader:`, `Menu:`, `Companion:`, `NVN:`, `SVC:`, `Docs:`) and
says what is now true. The body says why, and names the run or the measurement that showed it.

## License

By contributing you agree that your contribution is licensed under the MIT License of this repository. Code taken from
other projects must be named in [THIRD_PARTY.md](THIRD_PARTY.md) with its license.
