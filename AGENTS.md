# Working on this fork

This is a modified copy of [spedr/pikapro-engine](https://github.com/spedr/pikapro-engine).
`main` is that repository plus our own additions, such as named outcomes. Branch from it and
open pull requests against it in this fork. Never push to, or open issues or pull requests in,
the original repository.

**This repository is public.** Only engine work belongs here: nothing about the programs that use
it, their teams, opponents, strategy or results, and no saved games from a live site.

## Commands

`make setup` is the only target that needs the network. After it:

- `make lint`: rustfmt, clippy (with the Python layer) and the dependency rule
- `make test-rust`: the Rust tests, with the recorded Showdown battles
- `make test-python`: builds the Python extension, then runs its tests
- `make test`: both

Use these rather than `cargo` directly: they put cargo on `PATH`, keep its downloads in `target/`
and work offline. For one crate or test, take the settings from the Makefile, for example
`make test-rust ARGS="-p pikapro --test outcomes"`. `tools/full-gate.sh` is the full gate
before a release and needs the network.

## Rules

- Results must stay the same: a battle that uses no new feature replays exactly as before, with
  the same random draws (`docs/DETERMINISM.md`). Never edit a recorded fixture to make a test pass.
- The core crates have no external dependencies.
- A change to the Python API also updates the type stubs, `docs/python/`, the snapshot
  (`PIKAPRO_UPDATE_API=1`, see `docs/SHOWDOWN_REPIN.md`) and `CHANGELOG.md`.
- Keep additions in modules of their own with small hooks, so that upstream changes still merge.
- Versions, tags and releases are the owner's.
