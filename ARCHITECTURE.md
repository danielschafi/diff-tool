# Diff Tool — architecture

Status: architecture of the first usable build. The [product spec](PRODUCT_SPEC.md) also records later capabilities.

## Shape

One local Node 24 process serves a React browser app and owns repository access. TypeScript is used on both sides. Fastify provides JSON routes; the first build polls for live diff and answer updates, with server-sent events available as a later optimization. Vite builds the UI. The server shells out to Git with argument arrays and stores review state in SQLite through Node's `node:sqlite`. No cloud account is involved. The same process runs beside a local or SSH-hosted repository.

```text
Browser (React, full-screen review)
       │ JSON, loopback by default
       ▼
Diff Tool (Fastify, TypeScript) ── Git CLI ── repository
       │                       ├─ SQLite ── turns, drafts, answers
       │                       └─ hook CLI ── capture / ready / answer
       └─ agent adapter ── Herdr hc connect (first connector)
```

The UI has one review surface: a collapsible file list and a diff stream. A line `+` opens one inline composer below the selected code. **Request change** is the explicit default mode; **Ask** is the other mode. A visible segmented control and `Shift+Tab` while the composer has focus switch modes. Neither mode is inferred from text. A question's answer appears directly beneath that question in the diff. An optional per-session activity history can navigate back to anchored items; it is not a permanent chat column or separate clarification screen. The user can send one item now or add it to a batch.

## Repository and diff engine

- Canonicalize the repository root and worktree identity before looking up reviews, turns, or agent sessions. All Git calls run with that root as `cwd`, explicit argument arrays, `--no-ext-diff`, no pager, and `--` before paths. Never concatenate user refs or file names into shell commands.
- Model a review range as `{source, base, target, revision}`. Support worktree, commit, branch, and captured turn ranges first. Resolve commit and branch refs to object IDs for stable reviews. Pull requests are a later source adapter.
- For worktree review, include staged, unstaged, and non-ignored untracked files. Create a temporary Git index outside the worktree, populate it with the current worktree, and write a Git tree without touching the user's actual index. Compare that tree to the chosen base. The same snapshot operation records before and after states for agent turns. Keep snapshot errors visible; do not call an inferred range an exact turn.
- The first build returns structured files and hunks in one request. Preserve old/new line numbers, rename metadata, and binary placeholders; the browser receives diff lines, not raw ANSI terminal output. For very large changesets, split this into a summary request and file-level lazy loading before claiming the full performance target.
- The browser polls the worktree diff while it is open and refreshes in place when the revision changes. Commit, branch, and completed-turn reviews remain fixed. The current implementation returns all structured files in one response; file-level lazy loading is future work for very large changesets.

## Anchors and review state

SQLite stores repository/worktree identity, captured turns and snapshot tree IDs, review ranges, drafts, sent items, answers, and dispatch state. Each review item has a UUID, kind (`change` or `question`), immutable source revision, file path, diff side, line range, original text, nearby context, and target session ID. The original selection is always recoverable.

On a live diff revision, the browser first matches the original line number and text, then exact text nearest to the old line, then the nearest line on the same side. If the file still exists but no line matches, it shows the note below that file as an earlier-code note. A `line#hash` marker is included in agent feedback as a stale-edit check, but it is not the durable item ID: line hashes change whenever code changes. Keep the UUID and original code for routing answers and reconstructing context.

SQLite persists drafts and captured turns. The browser stores reviewed files, preferred navigation/layout, and chosen session locally. Live updates preserve the current React view and scroll position. The file list supports one-file and continuous modes; unified diff is the laptop default, and side-by-side is optional when width permits.

## Agent lifecycle

The first connector uses the current Herdr core `hc connect` JSON-RPC interface to discover terminals, read status, and send prompts. It dispatches to a pinned terminal ID with an idle precondition. If the terminal is busy or the precondition fails, keep the item queued; never guess a new terminal. The agent hook supplies turn boundaries and structured replies. Browsing Git diffs does not require a connector.

A small `diff-tool` hook command supports `turn start`, `turn ready`, `answer`, and `reply`. The agent skill calls `turn start` before work to capture a baseline and `turn ready` when it considers the changes ready to review. Locally, `ready` opens or focuses the browser. Over SSH it emits a clickable local link or notification and tunnel instructions. If capture was not started, the UI says the exact turn diff is unavailable and opens the worktree diff.

The same hook also runs as an MCP stdio server (`diff-tool mcp`) that exposes the operations as tools for agents like Codex and Antigravity: `diff_tool_start`, `diff_tool_ready`, `diff_tool_answer`, `diff_tool_reply`, and `diff_tool_open`. It speaks the MCP initialize/tools protocol with no extra dependencies, sends its usage instructions in the initialize response, and finds or starts the review server for the worktree on the first tool call. `diff-tool setup` writes the client configuration directly: `codex mcp add` for Codex, and the merged `~/.gemini/config/mcp_config.json` entry for Antigravity.

For a single **Ask now**, create one question ID and send only that question plus its selected code context. A working-agent question may cause code edits. Herdr's `terminal.send` can identify a sent turn, but `terminal.read` is not a reliable answer channel for full-screen agents. The skill therefore posts a structured answer with the question ID through `diff-tool answer`; the browser renders it below the original question. A question batch includes IDs for every question and requires one answer per ID. The hook posts agent feedback replies with request IDs as well. Isolated reviewer questions, follow-ups, and linked response turns are future work.

## HTTP surface in the first build

| Route | Purpose |
| --- | --- |
| `GET /api/bootstrap` | Repository, captured turns, matching Herdr sessions |
| `GET /api/diff` | Structured worktree, commit, branch, or captured-turn diff |
| `GET /api/refs?q=` | Bounded, searchable branch, tag, and recent-commit suggestions |
| `GET /api/notes`, `POST /api/notes` | List and create anchored items |
| `PATCH /api/notes/:id`, `DELETE /api/notes/:id` | Edit or remove an unsent draft |
| `POST /api/notes/:id/send`, `POST /api/notes/send-batch` | Deliver one item or a batch, or return a copyable prompt |
| `POST /api/notes/:id/cancel` | Cancel a queued send before dispatch |
| `GET /api/sessions` | Discover matching Herdr sessions |
| `POST /api/turns/start`, `POST /api/turns/:id/ready` | Capture turn boundaries |
| `POST /api/answers`, `POST /api/replies` | Record agent hook responses by item ID |

The hook CLI calls the same HTTP surface even when the browser is closed. Keep API additions driven by a tested user flow rather than making a broad plugin framework up front. Strict JSON schemas and more defensive validation remain to be added.

## Local access and SSH

Bind to `127.0.0.1` by default and validate `Origin` for browser mutations. An optional `DIFF_TOOL_TOKEN` protects mutations; the browser accepts it once through a `?token=` link, keeps it in session storage, and removes it from the visible URL. Keep this token on a loopback or authenticated preview link. Do not put repository content in external telemetry. For SSH, run the server on the repository host and forward its port through SSH; the browser remains on the laptop. A remote path is never treated as a local `file://` path. External editor launch and in-browser editing are deferred.

## Build order and verification

1. **Real review slice:** CLI starts the local server for a repository; browser shows worktree, commit, and branch diffs, changed files, continuous/file-by-file navigation, and an inline composer. Persist drafts, allow single or batch copy/export before a connector exists. Verify Git ranges, untracked files, anchors, 1280 × 800 layout, and keyboard switching.
2. **Turn slice:** Add the hook CLI, snapshot trees, turn timeline, ready event, and live worktree updates. Verify that opening after a captured turn shows its before/after diff; missing capture clearly falls back to worktree. Test line reanchoring after edits.
3. **Connected review slice:** Add Herdr session selection, queued dispatch, question-ID answers and feedback replies through the hook, single/batch send, and linked follow-up turns. Test with an actual `hc` session before claiming end-to-end Herdr support. If `hc` is unavailable in development, keep the connector capability visibly disabled and verify the hook protocol independently.
4. **Later:** PR source, external editor integration, other agent adapters, and richer themes. Add these only after the main review and answer loop is reliable.

Meaningful checks use temporary Git repositories with staged, unstaged, untracked, renamed, binary, and large files; a browser viewport check for the inline composer and answer; and a connector contract fixture for busy/idle races and out-of-order answer IDs. The quality bar is that the user can review a real diff, ask one question and see its answer at that line, then send precise feedback without losing context.

## References

- [Herdr core JSON-RPC schema](https://github.com/herdrdev/herdr-core/blob/master/schema/README.md)
- [Herdr review plugin, useful turn snapshot reference](https://github.com/persiyanov/herdr-reviewr)
