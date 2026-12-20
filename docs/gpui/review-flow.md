# Review flow sketch — GPUI port (pre-A1 design notes)

Proposal for the planned native app on top of baseline `3c0174c`. The current
product is the **browser UI** (`client/src`); everything below marked
*proposed* is design intent for A1+ and must not be read as existing behavior.
Keyboard shortcuts, panels and measurements here are inventions to be tested.

## Main window — macOS *proposed*

```text
parser / main           Worktree vs HEAD ▾   Unified ▾      session A · Pi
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

```text
parser / main — Diff Tool                                 ─    □    ×
File   Edit   View     Worktree vs HEAD ▾   Unified ▾    session A · Pi
Files 3/12   Ctrl+F    │ src/parser.rs                     −2 +4
  lib.rs               │  41    − parse(input)
  parser.rs            │     41 + parse(input.trim())            [+]
  tests.rs             │  Ask clarification · Queued for session A
                       │  Why trim here?                       Remove
Previous change        Next change            Batch (3) Ctrl+Shift+B ↑
```

Use Ctrl+Enter for Send on Windows. Follow system conventions for wheel scrolling, text selection and input methods.

## Key states *proposed*

```text
Loading     show progress; keep a stale marker on same-review refresh
Clean       show “No changes” and the selected comparison
Disconnected banner above diff: "Connection lost — retrying (3s)"; actions disabled
Denied      hide protected content; request a new review link
Failed      banner with reason + "Retry"; draft text preserved
Answer      card under the question line; scrolls in above viewport without
            moving the line under the cursor
```

## Rules carried from the port plan

- One prominent action per view (composer on a selection); quieter secondaries.
- Hover **and** keyboard focus reveal line actions; Escape returns focus.
- Refresh never blanks content; confirmations only after server ack.

## Quick usability script (both platforms, ~10 min)

Use synthetic code and a fake recipient. Give no hints.

1. Open a review. "Point to what changed in this file." (find + read)
2. Select a line and draft a question. "Who will receive it?" (recipient)
3. Save as draft, switch files, return. "Find your draft." (recovery)
4. Send it. "Was it sent? How do you know?" (acknowledgement)
5. Repeat 1–4 keyboard-only. Record every hesitation, lost scroll or
   ambiguous control; fix and retest.

Pass = steps 1–5 without help, correct recipient and sent/draft answers.
