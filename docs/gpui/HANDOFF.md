# Rust / GPUI handoff

**Resume on [PR #2](https://github.com/danielschafi/diff-tool/pull/2), branch `gpui/a1-browser-baseline`.** Last verified code: `922ff7c`. Do not start over on `main`. The [plan on PR #1](https://github.com/danielschafi/diff-tool/blob/docs/rust-gpui-port/RUST_GPUI_PORT.md) is on a separate branch, `docs/rust-gpui-port`.

The owner wants one implementation PR, periodic commits and pushes, and low-cost workers and reviewers. Use GLM-5.3 Flash or DeepSeek V4.1 Flash. Keep macOS and Windows equal priorities. The owner paused work for subscription limits, not a technical blocker.

## Local setup on the original Mac

```sh
cd ~/projects/diff-tool-gpui-a1
source ../.diff-tool-rust/setup.sh
git status -sb
gh pr checks 2
npm ci && npm run build
TMPDIR="$(realpath "$TMPDIR")" npm test
cd native
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo run --release --locked
```

The setup script sets local Cargo, rustup and target paths. It is outside Git. On another machine use [native setup](../../native/README.md). The pinned Rust version is 1.100.1. The Mac build uses runtime Metal shaders with Command Line Tools. Full Xcode was not required.

## What works

- A1: [UX sketches](review-flow.md), [browser evidence](baseline.md), deterministic fixtures and a repeatable draft-reload check. Both CI platforms passed browser smoke tests.
- A2: `scripts/gpui/contract.test.mjs` replays seven scenarios against a disposable Node service. `native/src/wire.rs` decodes checked-in examples. An earlier Windows path mismatch was fixed.
- A3–A5: the release binary opens a **synthetic prototype**. `stream.rs` virtualizes 100,000 additions. `composer.rs` tests local input only. No real review link, draft persistence or agent delivery is wired into the window. The browser remains the product.
- `native/src/rows.rs` indexes real wire hunks for both layouts. It is tested but not yet connected to the window. Do not cherry-pick `gpui/rows` again.
- Local verification: 12 Rust tests, rustfmt, strict Clippy and release build passed. The Node suite passed 39 tests with canonical `TMPDIR`. Three existing Git tests also fail on `main` with macOS’s symlinked temp path.

## Next actions

1. Check the latest Actions run on PR #2. Native Windows builds were still pending at handoff. Do not infer a Windows pass from a Mac build.
2. Inspect `git status` and `git log -1` in `../diff-tool-gpui-transport`. The worker received a stop request. Its work is local, unverified and **not in PR #2**. Preserve any uncommitted files.
3. For B1–B2, look for `native/src/api.rs` on `gpui/transport`. Intended API: `Connection::parse(&str)` and `load()` returning bootstrap and diff. Add `pub mod api;` in `native/src/lib.rs`. Add `url = "2.5"` and `reqwest = { version = "0.12.28", default-features = false, features = ["blocking", "json"] }` under dependencies. Regenerate the lockfile with `cargo test`. Check loopback-only transport, no redirects or proxies, wrong Pi session denial, token redaction and stale reads. Run blocking I/O and indexing off the UI thread. Get independent security review before enabling it.
4. For B3–B4, create `native/src/paint.rs`. The paint worker stopped before writing code. Intended API: `row(&DiffResponse, Row, bool, &gpui::App) -> gpui::AnyElement`. Keep the synthetic probe separate from real review content. Use a protected paste field, not URL arguments. Test the real client against a disposable service before claiming parity.
5. Finish the stage A checks before promoting a real review window. Verify VoiceOver and Narrator, foreground scroll timing at 60 Hz, and launch on a second machine. The [prototype notes](../../native/README.md) record timing limitations. Later stages C–E have not started.

Keep the user’s original checkout and local changes intact. An npm formatting-only stash named `npm autoformat package.json only` came from A1. It is not needed to build or resume.
