# Diff Tool · GPUI prototype

The default window accepts a local review link. It reads from the service and stores review preferences and marks locally. Only `--benchmark` opens the synthetic review and test composer. Neither mode sends feedback.

See [DESIGN.md](DESIGN.md) for the native UI design system, button hierarchy, motion rules, and formatting conventions.

## Clean release build

Start with a fresh checkout of the GPUI branch and an empty `native/target`. Install Git and [rustup](https://rustup.rs/). Use the standard Cargo directories. No local `setup.sh`, Node installation or service is needed to build.

- **macOS (Apple silicon):** Run `xcode-select --install` and finish the installer. Check `xcrun --find clang`. GPUI compiles Metal shaders at runtime, so the tested configuration needs no full Xcode.
- **Windows (x64):** Install Visual Studio Build Tools with **Desktop development with C++**, MSVC x64 tools and a Windows SDK containing `fxc.exe`. Use the `x86_64-pc-windows-msvc` rustup host. Open Developer PowerShell. GPUI compiles Direct3D shaders on Windows. If SDK discovery fails, set `GPUI_FXC_PATH` to the full path of `fxc.exe`.

Run these commands from the checkout root on each desktop:

```sh
cd native
rustup toolchain install
rustc -Vv
cargo build --release --locked
```

Check for Rust 1.100.1 and the expected host in `rustc -Vv`. The [toolchain file](rust-toolchain.toml) also installs rustfmt and Clippy. Keep [Cargo.lock](Cargo.lock) unchanged.

Launch `./target/release/diff-tool-native` on macOS or `.\target\release\diff-tool-native.exe` on Windows. Check that the link field appears without entering credentials. Close the window. A successful build does not verify launch on another machine.

## Check scrolling

1. From the repository root, run `node scripts/gpui/fixture.mjs large` using Node 24 or newer.
2. Copy the printed temporary path.
3. From `native/`, run `cargo run --release --locked -- --benchmark "PATH"` with that path.
4. Keep the window visible for 30 seconds. Record display refresh rate, power mode and timing output.
5. Repeat with `--benchmark` to inspect the automatic answer and layout changes. Watch a partially visible line.
6. Delete only the generated fixture when finished.

The benchmark loads 500 files before opening the window. Its clock excludes file loading. `--benchmark` without a path uses generated placeholder lines. All files are new, so split view has an empty old side.

The probe advances four lines per frame callback. Every 240 callbacks it alternates between inserting or removing answers and switching layouts. It checks the anchor again on the next callback. Callback intervals include display scheduling. They do not measure GPU time or guarantee presentation. Compare against the 16.7 ms p95 and 100 ms maximum targets on a 60 Hz display.

## Check text input

Keep GPUI Kit’s `Textarea` and one `TextareaState` for the [benchmark composer](src/composer.rs). Reusing the state preserves selection, input composition and undo history without a custom editor. The app controls mode, label and Shift+Tab. It does not save drafts. The review window uses single-line `Input` controls instead.

Run `cargo test --locked switching_modes_keeps_multiline_input` from `native/`. The test exercises a Japanese pre-edit, emoji, multiline paste, undo, Shift+Tab, focus and accessible labels.

Use `cargo run --release --locked -- --benchmark` for the manual checks. The probe quits after 30 seconds. Restart it between checks as needed.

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
