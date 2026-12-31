# Vendored crates

## alacritty_terminal 0.26.0 (Apache-2.0)

The web client runs the same terminal emulator as the desktop app. Upstream
depends on `polling` and `home` unconditionally, which do not build for
`wasm32-unknown-unknown`. The only changes (tests left out):

- `Cargo.toml`: `polling` and `home` are dependencies only off wasm32.
- `src/lib.rs`: `event_loop`, `thread` and `tty` are compiled only off wasm32.

To update: copy the new `src/`, `Cargo.toml` and licence from the cargo
registry and redo those edits.
