# Live range and turn replay

The Node test starts a loopback service on a temporary Git repository. It creates a linked worktree, local captures, and two fake Pi sessions. It calls public HTTP endpoints. It does not send reviews.

From the repository root, run `npm ci`. On macOS, run `export TMPDIR="$(realpath "$TMPDIR")"`.

- Node only: `node --test scripts/gpui/range-parity.test.mjs`
- Node and native: `DIFF_TOOL_RANGE_PARITY_NATIVE=1 node --test scripts/gpui/range-parity.test.mjs`

The second command requires Cargo on `PATH`. See [the handoff](../../../../docs/gpui/HANDOFF.md) for local setup. Node builds the Rust test before starting the service so a cold build cannot expire the fake Pi sessions. Node then writes a temporary corpus and runs the compiled test against the live service. Plain `cargo test --locked` leaves that test ignored so the native build does not require Node.

Node checks the Git endpoints, changed lines, session scope and revision for each successful comparison. Rust checks its selected worktree and session, then compares the typed diff with the validated Node response. The linked-case bootstrap still describes the original repository; the worktree list and distinct linked diff identify the selected tree.

## Observed differences

- Node returns `400 Turn is not ready` for both a missing capture and a capture still in progress. Native checks bootstrap first and reports different errors for those cases.
- Node returns `404 Turn not found` for another Pi session's capture. Native reports that the requested turn is unavailable. Neither returns a diff.
- Both reject an exact turn request on a linked worktree. Switching to that worktree instead selects its live diff.

This checks the HTTP service and the native connection API. It does not drive the browser or GPUI window.
