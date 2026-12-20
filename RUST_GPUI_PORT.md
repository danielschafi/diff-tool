# Diff Tool in Rust and GPUI

Proposal only · baseline `3c0174c` · start with **A1**, not a rewrite.

Open a review, find the changed line, ask about it, and read the answer without losing your place. That is the demo for the port.

## What ships when

1. **Read-only preview:** the GPUI app on macOS and Windows opens an existing local review. No agent or native database required.
2. **Daily use:** the app handles drafts, live refresh, delivery and SSH-forwarded reviews through the existing Node service.
3. **Rust distribution:** a Rust service and CLI run without Node for standalone use. Keep the browser build for remote and unsupported desktops. Keep Pi's host extension in TypeScript.

These are proposed release boundaries. Approve each independently. Keep the current CLI and browser as defaults until the last gate. Never require a native window on the repository host. Treat macOS and Windows as equal desktop targets from the first prototype. Run each stage gate on both. Defer the Linux desktop release, PR review sources, an editor and new agent capabilities. Linux service support stays in scope.

Use [current setup](README.md), [remote and release flows](ADVANCED.md), and the actual code as the compatibility baseline. [Product goals](PRODUCT_SPEC.md) include future features. Do not silently turn those into parity requirements. Recheck `main` before each milestone, especially changes to highlighting and agent setup.

## What should feel good

Before A1, sketch the review flow on macOS and Windows. Use these rules to judge each design, not just the finished app.

- **Make the next action obvious.** At a glance, I should know what changed, where I am and who will receive feedback. Give the current task one prominent action. Keep secondary actions nearby but quieter.
- **Keep the page still.** Reserve space for line actions and status icons. Hover must not move text. When an answer arrives above me, the line I am reading stays under my eyes.
- **Respond before the work finishes.** Show a pressed state or selection on the next frame. Keep scrolling and typing available while data loads. Only show “Saved” or “Sent” after confirmation.
- **Make mistakes cheap.** Let me back out of a picker or composer with Escape. Restore focus to the control I came from. Keep my text. Put failures and a safe next step beside the affected item.
- **Feel native, not identical.** Use each system’s window controls, menus, text editing and scrolling behavior. Show ⌘F on Mac and Ctrl+F on Windows. Test a trackpad and a wheel mouse. Keep labels and buttons sharp and usable when moving between displays.

**Quick UX check:** Ask someone unfamiliar with the app to find a change, draft a question, switch files and return. Give no hints. Can they find their draft, name its recipient and tell whether it was sent? Repeat with only the keyboard. Record each hesitation or lost place and retest after fixes.

## The window

```text
repo / worktree    Worktree vs HEAD ▾       Unified ▾    Pi · session A
──────────────────────────────────────────────────────────────────────
Files  3/12   ⌕  │ src/parser.rs                         −2  +4    ✓
✓ lib.rs         │ @@ parse_record
  parser.rs      │   41     −  parse(input)
  tests.rs       │      41  +  parse(input.trim())                  [+]
                 │            Request change | Ask clarification
                 │            Keep leading whitespace for quoted rows.
                 │                                    Queue   Send now
──────────────────────────────────────────────────────────────────────
Previous change    Next change                          Batch (2)  ↑
```

- Give code the space. Start with a 224 px collapsible file rail, a 40 px toolbar and a 20 px code line. Use logical pixels and let rows grow with text size. Hide the empty batch tray.
- Use system UI type, aligned monospace gutters, quiet separators and one focus accent. Use light and dark system palettes. Reserve diff tints for changed spans and rows. Keep `+` and `−` visible without color.
- At 1280 × 800, keep the selection and composer visible together. Scroll long lines inside the code pane. Collapse the rail before clipping controls. Start unified. Keep split panes vertically aligned across insertions and cards.
- Show the line action on hover **and** keyboard focus. Escape returns focus to the line without dropping text. Keep one inline composer. Show answers beneath questions. Never slide a chat panel over code.
- Keep old content during refresh. Show a quiet stale marker, not a blank screen. Distinguish clean, loading, disconnected, denied, and failed states. Disable unsafe actions with a reason. Respect reduced motion.

## Boundaries

```text
GPUI window → review state + actions → typed HTTP client → one service per worktree
Browser / CLI / Pi / MCP ────────────────────────────────────┘
                                              Git · SQLite · connectors
```

Start with one Rust package under `native/`. Keep `ui`, `review` and `api` as modules. Extract shared wire types only when the Rust service needs them. GPUI owns focus, rendering and input. Pure review logic owns selection, navigation and pending edits. The server owns IDs, Git, saved notes, session access and delivery. Never open SQLite from the window.

Run HTTP, decoding, row indexing and highlighting off the UI thread. Apply immutable results on the UI thread. Key requests by connection, worktree, session, source, comparison and generation. Cancel obsolete reads and reject late results. Keep at most one poll in flight per resource. Back off on failure. Never auto-retry a write after a lost response.

Keep the original note anchor separate from its visible position. Restore scroll by file, side, line and pixel offset, not row number. Render visible rows plus a small buffer. Measure variable-height cards separately. Bound caches by bytes and revision. Drop old content on connection changes.

## Work cards

Take one numbered card per PR, in order within each stage. Start each stage only after the previous gate passes. Each bold phrase names the change. The last sentence gives the check. Split any card that needs more than two days into a fixture PR and a behavior PR. Never combine a backend switch with a UI change.

### A · Prove the risky parts

- [ ] A1 **Record the browser baseline.** Use a disposable Git repo and fake sessions. Create repeatable generators for both performance fixtures below. Record the commands, browser measurements, screenshots and keyboard steps for the demo. Reopen a saved draft and match its line.
- [ ] A2 **Freeze the wire examples.** Capture sanitized requests, responses and errors from `client/src/api.ts`, `shared/types.ts` and `server/index.ts`. Include Pi access denial and copy-only sends. Replay against Node without real credentials.
- [ ] A3 **Prove GPUI builds.** Pin a tested GPUI revision, Rust toolchain and lockfile. Check licenses and document prerequisites for both platforms. Build in clean macOS and Windows CI jobs. Open each release build on a second machine running its target OS.
- [ ] A4 **Prove text input.** Test a multiline field with composition, emoji, paste, undo, selection and keyboard focus. Verify VoiceOver on macOS and Narrator on Windows can identify the field and actions. Compare a maintained GPUI text field with a minimal custom input handler. If neither passes, stop the port and keep the browser.
- [ ] A5 **Prove scrolling.** Replay A1's large fixture without HTTP. Insert full answers above the viewport. Resize, scroll and switch layouts. Measure frame times and verify the top line stays fixed.

**Gate:** publish evidence and the dependency choice. Resolve input, accessibility or scrolling failures before building the real window.

### B · Read a real review

- [ ] B1 **Open a link.** Accept a pasted loopback review URL, including forwarded ports. Reject redirects, credentials in authority and non-loopback destinations. Keep tokens in memory only. Check logs and recent items for leaks.
- [ ] B2 **Connect.** Map `?token=` and Pi `?session=pi:…#review=…` to the two headers in `client/src/api.ts`. Preserve worktree and turn selection. Test denied, expired and wrong-session links without broadening access.
- [ ] B3 **Show the shell.** Render repository, comparison, target and searchable files from bootstrap and worktree diff. Compare counts with the browser. Test empty and failed loads.
- [ ] B4 **Draw unified hunks.** Map old/new line numbers, metadata and selection to stable rows. Compare staged, unstaged, untracked, renamed, deleted, binary and submodule examples with `server/git.test.ts`.
- [ ] B5 **Navigate.** Add file and hunk actions, reviewed marks and continuous mode. Persist layout and navigation locally. Scope reviewed marks to worktree and range. Restart and verify isolation.
- [ ] B6 **Choose a range.** Port ref search, commit, branch and linked-worktree selection from `client/src/RefPicker.tsx` and `App.tsx`. Reject stale search responses. Verify refs resolve to the intended comparison.
- [ ] B7 **Open turns.** Show capture status and the selected session's timeline. Reject turns from another worktree. Show a labeled fallback for missing capture. Never present a worktree diff as an exact turn.
- [ ] B8 **Add split view.** Align replacements, gaps and selections. Switch layouts on a deleted range. Verify identical file, side, code and pixel offset from the top visible line.
- [ ] B9 **Polish code.** Match `client/src/syntax.test.ts` with cached syntax spans. Fall back to plain text on long lines. Verify byte-exact copy for valid UTF-8. Defer word changes and whitespace controls.
- [ ] B10 **Measure the real app.** Cap revision caches by bytes. Switch connections and verify eviction. Run A1's commands against Node and GPUI. Publish browser and native results side by side.

**Gate:** review a real repository with no agent using keyboard and pointer. Compare both palettes at laptop size, on Retina and at 125% and 150% Windows scaling. Run the performance checks below.

### C · Keep review context

- [ ] C1 **Select and compose.** Support line and same-side range selection. Default to Request change. Switch explicitly with Shift+Tab. Verify Escape, reopen and source changes preserve text or ask before discarding it.
- [ ] C2 **Save a draft.** Create, list, edit and remove unsent notes via `/api/notes`. Keep unknown anchor fields. Show unsaved state on failure. Reopen in the browser and verify revision, range and text.
- [ ] C3 **Refresh safely.** Allow one outstanding poll per resource. Test backoff and recovery during a stalled connection. Poll live worktree changes and notes independently. Keep completed turns and resolved refs fixed. Simulate a slow old response after switching reviews. Verify no stale content or lost edits.
- [ ] C4 **Move markers.** Match same-side text at the old line, then nearest matching text, then nearest suitable line. Retain original context in history for removed files. Test duplicates, renames and deletion.
- [ ] C5 **Show answers.** Route answers and replies by note ID. Insert a full answer beneath an earlier question above the viewport. Verify out-of-order replies neither steal focus nor shift the selected line.

**Gate:** run the quick UX check on both platforms. Edit a file during composition. Save, reconnect and reopen. Recover the original selection and one saved note, not two.

### D · Deliver feedback

- [ ] D0a **Protect previews on Node.** Add a non-sending preview for single and batch sends. Return the exact payload, destination and an opaque version for each note. Test against `server/delivery.test.ts` and add examples to A2.
- [ ] D0b **Reject stale sends.** Check authorization, versions, destination and payload atomically when reserving the send. Keep legacy callers compatible. Disable native sends without this capability. Edit one note in the browser after preview. Verify zero dispatches and require a fresh preview.
- [ ] D1 **Preview and copy.** Show selected IDs, code, body and pinned destination. Use the server's returned payload for copy mode. Test Codex and Antigravity without Herdr. Never label a copied prompt delivered.
- [ ] D2 **Send one.** Send only the selected note. Disable repeat clicks. Drop the response after delivery and reconcile with saved status. Show uncertainty instead of resending.
- [ ] D3 **Send a batch.** Preview the exact list. Reject mixed destinations. Test two questions and an excluded draft. Match reversed answers to their own lines.
- [ ] D4 **Exercise Pi.** Follow `server/pi.ts` and `bin/pi-bridge.ts`. Use two sessions in one worktree. Confirm direct delivery and replies stay private to the selected session.
- [ ] D5 **Exercise Herdr.** Pin the terminal ID. Extend `integrations/herdr/client.test.ts` for busy, idle race and missing terminal. Add queue and cancellation tests for `server/herdr.ts`. Verify once with real `hc` before enabling direct send.
- [ ] D6 **Launch and reconnect.** Add an opt-in native launcher beside `bin/launch.ts`. Hand off credentials privately, not through process arguments. Preserve browser fallback. Drop an SSH tunnel and reconnect to the same verified review.

**Gate:** complete the demo with Pi, Herdr and copy mode. Test an SSH-hosted repo without a display. Keep unavailable connectors disabled. Publish opt-in builds: signed and notarized on macOS, signed on Windows. Verify install, launch, update and rollback on both.

### E · Replace the service behind the same API

Use separate temporary repos and database copies for Node and Rust comparisons. Never run both against one live store. Normalize only documented differences such as timestamps and generated IDs. Never shadow real sends.

- [ ] E1 **Start a headless Rust service.** Match the worktree port file and `/api/health` fields `ok`, `repo`, `pid` and `pi: 1`. Match loopback binding, origin checks, token handling and Pi authorization. Run negative tests before exposing review data.
- [ ] E2 **Read Git ranges.** Port root discovery, linked worktrees, refs, commit parents and merge bases from `server/git.ts`. Use argument arrays and path separators. Compare tricky paths and unborn HEAD behavior.
- [ ] E3 **Snapshot worktrees.** Use a temporary index. Test ignored files, submodules, capture failures and cleanup. Compare real index bytes and working files before and after.
- [ ] E4 **Parse diffs.** Match IDs, revision, paths, hunks, counts and binary placeholders. Run the B4 corpus through both servers. Reject unexplained differences.
- [ ] E5 **Read SQLite copies.** Inspect `server/store.ts` read-only before opening a writer. Legacy stores have no explicit version. Match tables, columns, keys and constraints against approved layouts. Reject altered version-zero and unknown future fixtures without writing. Compare notes, turns and anchors with `server/store.test.ts`.
- [ ] E5a **Exclude concurrent writers.** Give both services one worktree lifetime lock before opening SQLite. Use one backend choice across CLI, Pi and MCP. Block cutover until old launchers that bypass the lock are disabled or upgraded. Race startup and rollback. Verify only one process runs interrupted-send recovery.
- [ ] E5b **Protect historical turns.** Preserve `refs/diff-tool/turns/<id>/{before,after}` and reachable objects alongside SQLite backups. Inject a crash between ref and database writes. Repair missing refs from verified objects or mark capture unavailable. Restore into a disposable repo, run Git garbage collection and reopen old turns.
- [ ] E6 **Write review state.** Match draft transitions, capture boundaries and structured answers. Inject a crash mid-write. Reopen the copy with Node and verify committed data only.
- [ ] E7 **Port delivery.** Match D0a–D0b, copy formatting, queue persistence, cancellation and restart behavior. Repeat D1–D5 against fake transports before separate live trials.
- [ ] E8 **Serve both clients.** Serve the built browser assets and all remaining HTTP routes. Run A2 plus browser and GPUI smoke tests against Rust. Verify SSH forwarding on Linux.
- [ ] E9 **Replace standalone commands.** Match launch, discovery, remote links and manual hooks. Run `server/launch.test.ts` scenarios against packaged binaries with Node absent.
- [ ] E10 **Keep agent entry points working.** Match MCP stdio and setup behavior in `bin/mcp.test.ts` and `bin/setup.test.ts`. Test repeat setup in a disposable home. Verify MCP uses the selected service without starting Node.
- [ ] E11 **Adapt Pi launch.** Route `bin/pi-bridge.ts` through the shared launcher instead of always spawning Node on a miss. Keep Pi's host runtime. Compare its `snapshotWorktree` results with Rust. Test cold start, reuse, stale port, wrong repo and missing `pi: 1`.

**Gate:** compare all supported flows with Node. Stop the old service, back up SQLite and retained Git objects together, verify restore, then start Rust by explicit choice. Rehearse switching back with newly saved notes intact. Block rollout on incompatible writes, missing data, duplicate delivery or access changes. Keep the old package available. Removing it needs a separate decision.

## Performance checks

Proposed targets, not measurements. Test release builds on a 16 GB Apple silicon Mac and a 16 GB Windows laptop at 60 Hz. Record hardware and results separately. Both must meet the targets. Record OS, Git, display scale, toolchain and service version. Use the same machine and inputs for both clients.

| Fixture | Measure | Target |
| --- | --- | --- |
| Local running service, 50 files × 100 changed lines | Process start to first readable hunk, 20 fresh launches | p95 ≤ 1 s |
| 500 files × 200 changed lines | Key press to painted selection, 200 jumps | p95 ≤ 50 ms |
| Same large review | 30 seconds of continuous scrolling with cards | p95 frame ≤ 16.7 ms; no stall over 100 ms |
| Same large review | Native peak resident memory across ten reloads | ≤ 300 MiB; no sustained growth |

Report service time, response bytes, decode time, first paint and service memory separately. Measure cold service startup and forwarded links separately from local UI latency. Use synthetic code only in shared traces.

`GET /api/diff` currently returns the whole diff. Virtual rows alone cannot reduce transfer or decoding cost. If B misses budget, profile first. If payload size dominates, add an optional summary and per-file fetch to Node before continuing. Pin every fetch to a revision. Reject mixed revisions. Keep the old endpoint for older clients. Add both paths to A2 and E8. Re-run the same checks at every release gate.
