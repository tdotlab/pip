# Pip

Fallout: New Vegas modlist builder for Mod Organizer 2. Rust workspace: the
library `crates/pip-core` and the CLI `crates/pipnv` (binary `pipnv`).

- Using Pip to build a modlist: follow `skills/pip/SKILL.md`.
- Working on Pip itself: read `docs/ARCHITECTURE.md`, then `docs/STATUS.md` for
  what is verified and what is not. Record design choices in `docs/DECISIONS.md`.

## Commands

If `cargo` is not on PATH, the machine may have a portable toolchain: set
`CARGO_HOME`, `RUSTUP_HOME` and PATH to it (the project's vault note says where).

```
cargo test --workspace
cargo clippy --workspace --all-targets   # keep it at zero warnings
cargo fmt --all
```

## Rules

- All disk changes go through `pip-core::apply`; it backs up the profile first and
  never touches mod folders Pip did not create (without `--force`).
- Tests must run offline. Network goes through the `lock::Remote` trait; tests
  use `FakeRemote`. Build fixtures with `archive::tests::make_zip` and
  `plugins::tests::write_plugin`.
- Do not call `std::env::set_var` in tests (unsafe in Rust 2024, races).
- Anything about MO2 or Nexus behaviour that has not been checked against the
  real thing goes in `docs/STATUS.md` under "Unverified".
- The repo is public. Never commit API keys, lock files from real lists, or
  personal paths beyond examples.
