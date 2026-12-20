# Rust / GPUI handoff

**Resume on [PR #2](https://github.com/danielschafi/diff-tool/pull/2), branch `gpui/a1-browser-baseline`.** Last verified code: `0a702fd`. Do not start over on `main`. The [plan on PR #1](https://github.com/danielschafi/diff-tool/blob/docs/rust-gpui-port/RUST_GPUI_PORT.md) is on a separate branch, `docs/rust-gpui-port`. The transport worktree and `gpui/transport` commit `4de3617` are already integrated; do not cherry-pick them again.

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
- **Real read-only window (B3–B4):** default launch shows a masked link field. Enter or “Open review” loads bootstrap + diff on a background thread (generation-guarded), then renders a file rail (click jumps the diff) and a virtualized diff via `native/src/paint.rs` + `native/src/rows.rs`, unified or split with scroll anchor preserved across layout switches. GPUI tests drive the full path: bad link → error phase; fake local service → Loaded → toggle split. The release binary was launched on a real display and stayed alive with no log output. `--benchmark <path>` still runs the synthetic 100k-line scrolling probe.
- **Total:** 24 Rust tests, strict Clippy, rustfmt, release build all pass. Node suite: 39 tests pass with canonical `TMPDIR` (3 pre-existing Git tests fail on `main` with the symlinked macOS temp dir).

## Not done / next actions

1. **Check PR #2 CI.** Baseline jobs pass quickly; native macOS/Windows jobs take minutes (cold Cargo cache) and were still running at last check. Do not infer a Windows pass from macOS.
2. **B5–B9:** reviewed-file marks persisted per range, continuous/file navigation modes, ref/branch/commit picker (`/api/refs` — wire types exist, no client call yet), turn timeline UI, syntax highlighting (browser has `client/src/syntax.ts`; native paints plain text today). Keep drafts/sends (stage C) out until read-only parity is solid.
3. **Stage A gates still open:** VoiceOver + Narrator manual checks, foreground 60 Hz scroll timing on both platforms, launch on a second machine per OS. Timing limits are recorded in [native README](../../native/README.md).
4. **Stage C–E not started.** The composer in the window is still the benchmark-mode local-only widget; real drafts, delivery, Pi/Herdr send and the Rust service remain future stages per the plan.

Real-window screenshots were not captured: driving the app needs macOS Accessibility/Screen Recording approval, which was not granted in the agent session.

Keep the user’s original checkout (`~/projects/diff-tool`, branch `main`) and its local changes intact. The `npm autoformat package.json only` stash is disposable A1 debris; it is not needed to build or resume.
