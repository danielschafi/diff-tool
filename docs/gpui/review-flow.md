# Review flow sketch — GPUI port (pre-A1 design notes)

Proposal for the planned native app on top of baseline `3c0174c`. The current
product is the **browser UI** (`client/src`); everything below marked
*proposed* is design intent for A1+ and must not be read as existing behavior.
Keyboard shortcuts, panels and measurements here are inventions to be tested.

## Main window — macOS *proposed*

```text
diff-tool-gpui-sketch   Worktree vs HEAD ▾   Unified ▾      session A · Pi
──────────────────────────────────────────────────────────────────────────
Files 3/12  ⌕          │  src/parser.rs        −2 +4              ✓ reviewed
 ● lib.rs              │  @@ parse_record
   parser.rs           │   41   − parse(input)
   tests.rs            │        + parse(input.trim())            [ + ]
──────────────────────────────────────────────────────────────────────────
                       │  Request change · Ask clarification
                       │  ┌ composer — keeps leading whitespace ┐
                       │  └────────────────────  Queue  ⌘↩ Send ┘
──────────────────────────────────────────────────────────────────────────
 ◀ Prev change          Next change ▶              Batch (2) ⌘⇧B  ↑
```

## Main window — Windows *proposed*

Same layout, native chrome: title bar with min/max/close at the right,
`Ctrl+F` find, `Ctrl+↩` send, `Ctrl+Shift+B` batch. Menus live in the title
bar, not a macOS menu bar. Scroll and text editing follow Windows conventions
(wheel scrolling, IME composition). Layout, tints and actions identical —
native, not identical.

## Key states *proposed*

```text
Loading     rail rows pulse; last diff stays visible; quiet "stale" chip
Clean       file list + diff as above
Disconnected banner above diff: "Connection lost — retrying (3s)"; actions disabled
Denied      banner: "This link is not authorized for session A"; read-only
Failed      banner with reason + "Retry"; draft text preserved
Answer      card under the question line; scrolls in above viewport without
            moving the line under the cursor
```

## Rules carried from the port plan

- One prominent action per view (composer on a selection); quieter secondaries.
- Hover **and** keyboard focus reveal line actions; Escape returns focus.
- Refresh never blanks content; confirmations only after server ack.

## Quick usability script (both platforms, ~10 min)

For each participant: no hints, observe only.

1. Open a review. "Point to what changed in this file." (find + read)
2. Select a line and draft a question. "Who will receive it?" (recipient)
3. Save as draft, switch files, return. "Find your draft." (recovery)
4. Send it. "Was it sent? How do you know?" (acknowledgement)
5. Repeat 1–4 keyboard-only. Record every hesitation, lost scroll or
   ambiguous control; fix and retest.

Pass = steps 1–5 without help, correct recipient and sent/draft answers.
