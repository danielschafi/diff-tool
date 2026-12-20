# Diff Tool · GPUI prototype

This is a local interaction test, not a replacement for the browser. The window shows synthetic additions. It does not contact an agent, open your Git repository or send feedback.

## Build

Install [rustup](https://rustup.rs/) and Git. On macOS, install Apple Command Line Tools with `xcode-select --install`. On Windows, install Visual Studio Build Tools with **Desktop development with C++** and the Windows SDK.

From `native/`, run:

```sh
rustup toolchain install
cargo run --release --locked
```

The toolchain file pins Rust, rustfmt and Clippy. GPUI 0.3.0 and GPUI Kit 1.0.0 use Apache-2.0 licenses. GPUI Kit provides themed controls and bundled icons. The macOS build uses runtime Metal shaders. The local release build did not require full Xcode. Check third-party notices before distributing binaries.

## Check scrolling

1. From the repository root, run `node scripts/gpui/fixture.mjs large` using Node 24 or newer.
2. Copy the printed temporary path.
3. From `native/`, run `cargo run --release --locked -- --benchmark "PATH"` with that path.
4. Keep the window visible for 30 seconds. Record display refresh rate, power mode and timing output.
5. Run again without `--benchmark` to scroll manually. Toggle answers and split view while reading a partially visible line.
6. Delete only the generated fixture when finished.

The benchmark loads 500 files before opening the window. Its clock excludes file loading. The preview without a path uses generated placeholder lines. All files are new, so split view has an empty old side.

The probe advances four lines per frame callback. Every 240 callbacks it alternates between inserting or removing answers and switching layouts. It checks the anchor again on the next callback. Callback intervals include display scheduling. They do not measure GPU time or guarantee presentation. Compare against the 16.7 ms p95 and 100 ms maximum targets on a 60 Hz display.

## Check text input

GPUI Kit owns selection, undo history, input composition and accessibility. The prototype keeps one textarea alive when changing modes. Nothing is saved. The automated test exercises a Japanese pre-edit, emoji, a multiline paste, undo, Shift+Tab, focus and accessible labels.

On macOS with VoiceOver and Windows with Narrator:

1. Focus the textarea. Verify the screen reader announces “Request change details”.
2. Compose text with an input method. Add an emoji and a second line.
3. Select all, paste different text and undo. Verify the original text returns.
4. Press Shift+Tab. Verify the label changes to “Clarification question” without moving the caret.
5. Use the mode buttons with the keyboard. Confirm their names and selected states.

An accessible tree in a test window does not prove screen reader behavior. Both manual checks remain open.

## Prototype results

The release build opened on a 32 GiB Apple M6 Mac. A 30-second run with the large fixture and composer recorded 1,067 callbacks. The p95 interval was 33.35 ms and the maximum was 43.75 ms. The window was inactive or hidden for 844 callbacks. The display reported 8.33 ms between refreshes. An earlier run also recorded a 9.5-second gap. The benchmark now reports inactive callbacks and disables GPUI’s inactive-window throttle only in benchmark mode. A foreground run recorded 3,591 callbacks, no inactive callbacks, p95 8.38 ms, maximum 68.91 ms and 131 MiB peak resident memory. Repeat at 60 Hz on both platforms before sign-off.

## Development checks

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
```

Run `node --test scripts/gpui/*.test.mjs` from the repository root after `npm ci` to replay the browser service contracts. The tests use a temporary Git repository, local synthetic tokens and no live agent.
