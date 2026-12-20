# Rust / GPUI handoff

**Resume on [PR #2](https://github.com/danielschafi/diff-tool/pull/2), branch `gpui/a1-browser-baseline`.** Last locally verified code: `ee49eb1`. Check `gh pr checks 2` for the latest CI result. Do not start over on `main`. The [plan on PR #1](https://github.com/danielschafi/diff-tool/blob/docs/rust-gpui-port/RUST_GPUI_PORT.md) is on a separate branch, `docs/rust-gpui-port`. The transport and highlight worktree commits are already integrated; do not cherry-pick them again.

The owner wants one implementation PR, periodic commits and pushes, and low-cost workers and reviewers. Use GLM-5.3 Flash or DeepSeek V4.1 Flash. Keep macOS and Windows equal priorities.

## Local setup on the original Mac

```sh
cd ~/projects/diff-tool-gpui-a1
source ../.diff-tool-rust/setup.sh   # local Cargo/rustup/target; outside Git
git status -sb
gh pr checks 2
npm ci && npm run build
TMPDIR="$(realpath "$TMPDIR")" npm test
cd native
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo run --release --locked        # opens link-entry window
cargo run --release --locked -- --benchmark <large-fixture-path>
```

Pinned Rust 1.100.1, GPUI 0.3.0, GPUI Kit 1.0.0. The Mac build uses runtime Metal shaders with Command Line Tools. On another machine use [native setup](../../native/README.md).

## What works (verified)

- **A1:** UX sketches, browser evidence, deterministic fixtures, draft-reload smoke on macOS + Windows CI.
- **A2:** wire contracts replayed against disposable Node service (`scripts/gpui/contract.test.mjs`); typed Rust decoders in `native/src/wire.rs` (8 tests).
- **Transport (B1–B2):** `native/src/api.rs` — strict loopback `Connection::parse`, pinned `localhost` resolution (all addresses must be loopback), no redirects/proxies, token + Pi review headers, secret/host/URL redaction in errors, 32 MiB body cap, Pi/turn fail-closed selection mirroring the browser. URL `target` is ignored for browser parity. Independent cheap-model security review done; its 3 findings are fixed. 20 lib tests pass.
- **Real read-only window (B3–B9):** default launch shows a masked link field. Enter or “Open review” loads bootstrap + diff on a background thread (generation-guarded), then renders a file rail (click jumps the diff) and a virtualized diff via `native/src/paint.rs` + `native/src/rows.rs`, unified or split with scroll anchor preserved across layout switches. The source bar switches worktree/commit/branch via `/api/refs` search chips and loads captured turns from a turn chip row. Reviewed marks toggle from rail buttons and persist per diff id in the platform data dir (`native/src/state.rs`, `$DIFF_TOOL_NATIVE_STATE_DIR` override); the split preference persists too. Syntax spans come from syntect (`native/src/highlight.rs`, computed off-thread per load/switch, ocean light/dark by window appearance) and render via GPUI `StyledText`. GPUI tests drive the full path: bad link → error; fake service → Loaded → split toggle → refs search → turn/worktree switches → reviewed toggle persists. The release binary was launched on a real display and stayed alive with no log output. `--benchmark <path>` still runs the synthetic 100k-line scrolling probe.
- **Rendering:** split metadata appears once across both columns. Empty files show a no-text-diff message. Binary badges match the browser.
- **Files and worktrees:** the rail filters displayed paths without changing diff indexes. The worktree picker switches only after a successful load. Linked worktrees hide turn controls and reject explicit turn links.
- **Comparison controls:** choose a branch or commit with an optional base. The timeline filters turns by session and labels local captures. A failed turn switch preserves the active session.
- **Total:** 69 Rust tests and 12 GPUI script tests pass. Strict Clippy, rustfmt and release build pass. Node suite: 39 tests pass with canonical `TMPDIR` (3 pre-existing Git tests fail on `main` with the symlinked macOS temp dir).
- **Navigation:** continuous and single-file modes, previous/next file and hunk actions, and saved mode preference. Layout changes during a switch now use the latest layout. Syntax and theme resources load once per process. TS/TSX use the JavaScript grammar. Dockerfile uses Bash.
- **Review fixes:** ref searches and source switches have separate tasks. Editing the query or disconnecting invalidates old results. Windows settings use `APPDATA` without `HOME`. Saves use same-directory replacement. Read failures protect the existing file and show a warning.
- **Selection groundwork:** `native/src/selection.rs` extracts exact UTF-8 from same-side ranges. Pointer and keyboard selection, clipboard integration and composer wiring remain open.

## Not done / next actions

1. **Check CI after `ee49eb1`.** At `4f41c6b`, macOS passed. Windows failed `auto_selects_latest_ready_turn_for_single_session` with a connection error. The fake server now explicitly uses blocking reads on accepted sockets. The API suite passed 20 consecutive local runs. Confirm Windows separately.
2. **Finish read-only review:** test selection and copy across layouts. Measure real review performance and cache use (B10).
3. **Stage A gates still open:** VoiceOver + Narrator manual checks, foreground 60 Hz scroll timing on both platforms, launch on a second machine per OS. Timing limits are recorded in [native README](../../native/README.md).
4. **C–E:** connect the benchmark composer to real selections and `/api/notes`. Verify browser round-trips before delivery. Preview versions and stale-send rejection belong to D0a/D0b, before native sends. The Rust service remains stage E.

Real-window screenshots were not captured: driving the app needs macOS Accessibility/Screen Recording approval, which was not granted in the agent session.

Keep the user’s original checkout (`~/projects/diff-tool`, branch `main`) and its local changes intact. The `npm autoformat package.json only` stash is disposable A1 debris; it is not needed to build or resume.
