# Replay Studio

The replay editor for [Horizon](https://github.com/horizon-rust/horizon), as a sandboxed WebAssembly mod
(`kind = "mod"`). Recording, `.mcpr` files and playback stay in the game; this mod drives them through the replay
calls of `horizon-mod-api` and draws the editor: recordings browser, timeline, free camera and camera paths.

Work in progress. F8 (rebindable in Controls) opens the studio screen: the recordings browser (open a recording,
the recordings folder), record and stop, and while a replay plays, pause, seek by 10 s, speed and close. The
timeline, free camera and camera paths arrive in later steps, tracked in
[horizon-rust/horizon#15406](https://github.com/horizon-rust/horizon/issues/15406) and
[#18628](https://github.com/horizon-rust/horizon/issues/18628).

## Build

This step uses the recording and recordings-list calls of the mod API (horizon-rust/horizon#19244, #19245), which
no published SDK carries yet: the newest is `sdk-f1bb66f` (Nightly 2026-11-22). The pin in `Cargo.toml` moves to
the first SDK that has them (`cargo horizon-mod update`), and CI builds once it does.

Builds run in CI (`.github/workflows/ci.yml`): format, clippy, tests and the wasm `.hmod`, kept as an artifact.
Locally, with `cargo-horizon-mod` installed from the pinned SDK build in `Cargo.toml`:

```sh
cargo horizon-mod check
cargo horizon-mod build --wasm
```

## Licence

MIT.
