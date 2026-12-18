# Diff Tool — product spec

Status: working product specification. Architecture and implementation can proceed against the confirmed interaction decisions below.

## Purpose

Diff Tool is a browser based review companion for coding agents. After an agent works, I can open a clean, full screen review workspace, understand exactly what changed, ask a focused question about selected code, and send precise change requests back to the agent. It also works for ordinary Git diffs when no agent is connected.

The reference experience is the ease of opening a review in the Codex or Antigravity VS Code extensions, with stronger inline questions and feedback. The interface should feel like a modern code review tool, not a terminal UI.

## Confirmed direction

- The first interface is a browser app. It uses the whole available screen on a laptop; it does not assume a CLI pane is visible beside it. A wide monitor may show more panels, but the core flow must fit a typical 13 inch laptop. When an agent calls an explicit Diff Tool skill or hook to mark a local turn ready, the browser opens or comes to the front. Over SSH, a clickable local review link or notification is sufficient.
- Herdr is the first agent connection to support because it is the current setup, not a permanent product dependency. Other agent CLIs should be able to connect later.
- The diff, composer, questions, answers, and sent change requests occupy one review pane. A line's **+** control opens one inline composer. **Request change** is the explicit default mode; **Ask clarification** is the other mode. The app never guesses which action the user intended. Each answer appears directly below its question in the diff. A per-session history can help revisit items, but there is no separate clarification screen or permanent conversation sidebar.

## Core journey

1. Open Diff Tool in a repository. If a captured turn exists for this repository, worktree, and selected agent session, show its latest turn; otherwise show current worktree changes. Clearly label the source, comparison point, repository, and connected agent session.
2. Scan changed files, review one file at a time or scroll continuously through them, navigate changes, and switch between unified and side by side diff layouts. Remember the preferred navigation mode. On narrow screens, the file list collapses and the diff uses the full width.
3. Select a line or range and click its **+** control. One inline composer opens under that code. Its visible mode switch offers **Request change** (default) and **Ask clarification**; **Shift+Tab** switches modes while the composer is focused. The selected mode is always clear before sending.
4. Choose **Send now** for one focused clarification, or **Add to batch** to ask several questions later. The answer appears directly below that question in the same diff, so review can continue in place. The working agent is selected by default; a separate reviewer can be chosen per question. A skill or hook returns each answer with its question ID so it lands at the right selection.
5. Choose **Send now** or **Add to batch** for a change request too. The batch tray previews the exact queued items and target session before **Send all**. The agent's subsequent changes can be reviewed as another turn.

## Diff selection

The source picker targets the following scopes; pull requests follow the first usable release:

| Source | Default comparison | Other comparison choices |
| --- | --- | --- |
| Current worktree | HEAD, including staged, unstaged, and untracked files | A commit or branch |
| Commit | Parent commit | Another commit or ref |
| Branch | Merge base with target branch | Another branch or ref |
| Pull request (later release) | PR base | A specific base ref when available |
| Agent turn | Snapshot at turn start | Earlier captured turn or ref |
| Multiple agent turns | Snapshot before first selected turn | Another captured boundary or ref |

The chosen range is visible in plain language and as refs or snapshot IDs. For commit and branch review, the comparison picker accepts any Git ref or commit and offers useful presets. Changing source or comparison never discards draft comments without warning. The first usable release prioritizes agent turns, the worktree, commits, and branches. PR diffs follow in a later release. A PR should be reviewable even if it is not checked out; sending an edit request requires a connected agent working in the matching checkout, or an explicit choice of target repository and branch.

Turn review is a first class entry point. A compact turn timeline shows when each turn ran, its status, changed file count, and whether an exact turn diff was captured. Selecting a turn shows the changes between its captured before and after states; this describes state changes, not proof that the agent authored every changed line. If capture was unavailable or a snapshot raced with changes from another process, the UI says so and offers a worktree or commit diff; it does not present an inferred diff as exact. Opening the browser after a turn should still work when a skill or hook started capture before that turn.

## Review workspace

- The default layout gives the diff most of the viewport. The file list can collapse, and the batch tray opens only when needed. On laptop widths, the inline composer and answer use the diff's width, without a conversation column. Offer both file-by-file review and continuous scrolling, and remember the selected mode. The visual direction is calm and minimal, with clear typography, restrained color, and motion used sparingly for state changes.
- The file list shows status, change size, reviewed state, and search. Files and hunks can be marked reviewed. Preserve this state per review range. Leaving the review does not require an approval or Done action; reviewed state, inline cards, and drafts persist.
- Syntax highlighting, word level changes, line numbers, whitespace controls, and sensible handling of renames, binary files, generated files, and large files are required. Large files load on demand with an explicit way to open them.
- Unified diff is the default on a laptop; side by side is available when space allows. Switching layouts preserves the selected line, drafts, and scroll context.
- Keyboard navigation covers files, changes, search, opening a question, and opening a change request. All actions remain discoverable with visible controls and accessible focus states.
- Agent edits refresh the current worktree or live turn diff in place, with a subtle update marker and no scroll jump. Commits, branches, and completed turns stay fixed and show that newer changes are available. Preserve the current review position and inline drafts. If lines move or disappear in a live diff, move a question marker to the nearest matching new line automatically, even when several matches are possible, without interrupting the review. Keep its original code and diff revision with the item. If the file no longer has a suitable line, keep the item in review history linked to its original diff. Line hash markers are a candidate for matching moved code; validate them with path, side, and diff revision before choosing an anchor scheme.

## Questions and answers

- A question is tied to a file, side, line range, and immutable diff revision. Clicking the selected line's **+** opens the shared inline composer, where the user explicitly selects **Ask clarification**. The visible mode switch and **Shift+Tab** shortcut do the same thing; typing alone never chooses a mode.
- **Send now** starts one focused question. It includes only that question, the selected lines, and relevant nearby code or diff. An isolated reviewer also receives available context from the reviewed turn, such as its prompt or transcript. Other draft items are excluded. The answer identifies when the agent's rationale is unavailable rather than inventing intent. **Add to batch** queues a question for later; sending several questions together still requires a distinct, question-ID-tagged answer under each question.
- Show queued, running, completed, and failed states. Stream an answer when the selected agent connection supports it. A retry keeps the question and anchor. An answer can cite files and lines, which open in the review.
- A question to the working agent may lead it to edit code if that helps answer. The inline question card distinguishes its answer from any resulting code changes. The live diff refreshes while preserving the card's position, and the changes remain reviewable as a subsequent turn. Sending an isolated reviewer question does not modify the working session. The user can explicitly turn an answer or follow up into a change request.
- The full answer appears immediately below its question in the diff. Following up uses the same inline card and lets the user choose the agent for each follow-up. No overlay or separate clarification view is required.
- Every answer must be linked to its question ID. The working agent uses a skill or hook to submit a structured answer; an isolated reviewer returns a structured result. Raw terminal screen scraping alone is not a sufficient answer channel.

## Feedback and agent connection

- Change requests use the same inline composer as questions, with **Request change** selected by default. They can be edited or removed before sending. Sending one request and sending the batch tray are both supported. Sent requests and agent replies appear below their code selection; a per-session history links back to the original diff. A batch includes only its selected items, and an earlier question answer is included only if the user explicitly attaches it. A response hook submits agent replies with request IDs; the documented Herdr terminal API alone does not provide reliable structured replies.
- At the start of a review, choose an agent session target when several sessions or worktrees match, and keep that target visible throughout; it can be changed explicitly. Before dispatch, show the exact payload and stable target session. Never send to whichever terminal happens to be active at that moment. Show **Queued**, **Sent**, **Working**, **Addressed**, or **Needs follow up** as applicable, and keep the link from each request to the resulting turn. **Addressed** requires an explicit user mark or a verified result, not just a completed agent turn.
- If the agent is busy, queue a question or change request visibly and dispatch when its connection reports a safe state, or let the user cancel it. Do not interrupt ongoing work without an explicit action.
- Diff browsing works without an agent connection. Ask and Send explain what connection is missing and offer a setup path. The review tray can copy or export the exact feedback payload for pasting into any CLI agent before a direct connector exists.
- The first connector uses Herdr's current documented `hc` interface for session discovery, status, turn events, and sending text. The product contract must not depend on Herdr pane layout or a legacy plugin socket. A separate question runner may use a background agent process to provide isolated, framed answers.
- Other CLI agents should be connectable through a small adapter contract covering session identity, turn boundaries, question execution, feedback dispatch, and capabilities. A connector may support only some features; the UI shows that accurately.

## Setup and SSH

- Installation and first launch should take a small number of clear steps. Starting a review requires a repository path, not an extension or plugin in every editor.
- The review service runs beside the repository, including on a remote host. A browser on a laptop can reach it through SSH port forwarding. It binds to loopback by default and uses a session token; remote access should not require a public server.
- An explicit Diff Tool skill or agent hook starts turn capture when work begins, so the user can open the browser after the agent finishes. The agent calls it again when it considers the work ready for review. The same integration can return question-ID-tagged answers from the working agent. The UI makes capture and answer-hook status visible and provides a clear setup path for Herdr. A manual snapshot mode remains available for unsupported agents. If capture was absent for a turn, label its exact diff unavailable and open the current worktree diff.

## Quality bar and release checks

- A first time user can install, open a repository, and inspect a worktree diff without connecting an agent. Setup for a Herdr turn review is guided and shows whether capture is active. A local turn explicitly marked ready opens or focuses the browser review; over SSH, its review link or notification is easy to use.
- On a 1280 × 800 laptop viewport, a changed file can be reviewed, questioned, and commented on without horizontal page scrolling or a permanently open side panel. The selected code and its answer remain easy to locate.
- A question sent while other feedback drafts exist includes only its own question and intended context. Its answer appears directly below the question at its code anchor. A batch of questions returns a separate answer to every question ID. Opening and closing an inline composer preserves the file, line, scroll position, and other drafts.
- A queued batch previews all items and its target session. After sending, the UI links the response turn to those items. Refresh and agent edits preserve inline cards and drafts.
- A repository with hundreds of changed files remains responsive: render the file list progressively and load diff bodies as needed. Establish measurable startup, interaction, and memory budgets in the architecture with a representative fixture.
- Keyboard and pointer paths work; focus is visible; color is not the only indication of additions, deletions, or status. Respect reduced motion.
- The service remains usable through an SSH tunnel and handles reconnects without losing persisted drafts, answers, or captured turns.

## Deliberate boundaries for the first release

- The browser is the primary interface. A VS Code extension or Herdr app mod can follow if useful, but the first release should not require either. Opening files in an external editor or editing them in the browser is deferred for now.
- A working agent may edit code while answering a question; Diff Tool shows those edits as changes to review and never treats the answer itself as approval of them.
- A turn diff is shown as exact only when its boundaries were captured. Historical turns that predate capture can still be inspected through available Git refs or current worktree state, with accurate labeling.
- Cloud accounts and public hosting are outside the first release. Remote use is through SSH forwarding.

## Architecture validation points

1. **Question runner:** The working agent is the default, and the user can choose an isolated reviewer for each question. Prove a reliable skill or hook that returns question-ID-tagged answers from the working session; terminal screen scraping may not be sufficient. Available turn context should help a separate reviewer with rationale questions, and missing context must be stated.
2. **Turn capture:** A skill or hook should start capture when work begins, with explicit capture state and a manual fallback for other agents. Validate the event timing and snapshot approach before promising exact state boundaries.
3. **Reuse:** Study [`herdr-reviewr`](https://github.com/persiyanov/herdr-reviewr) for Git scope and snapshot behavior, while treating its TUI and older Herdr plugin API as reference material rather than the UI or integration base.

## References

- [Herdr guide](https://herdr.dev/guide/)
- [Herdr core schema and `hc connect`](https://github.com/herdrdev/herdr-core/blob/master/schema/README.md)
- [Existing Herdr review plugin](https://github.com/persiyanov/herdr-reviewr)
