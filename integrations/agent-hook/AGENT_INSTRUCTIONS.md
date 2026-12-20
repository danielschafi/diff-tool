# Diff Tool agent hook instructions

Use these instructions in a coding agent's project skill or hook configuration when that agent works in a repository reviewed by Diff Tool. Run the commands from that repository. The Diff Tool server must be running for that repository; set `DIFF_TOOL_URL` if it is not on `http://127.0.0.1:3000`. If the server uses a token, set `DIFF_TOOL_TOKEN` in the agent environment.

This checkout exposes the hook as `node /path/to/diff-tool/bin/diff-tool.ts` on Node 24. Replace `/path/to/diff-tool` with its installed location.

If your client supports MCP (Codex, Antigravity, and others), prefer the MCP server: run `diff-tool mcp`, or `diff-tool setup <client>` to register it. `diff-tool setup codex` runs `codex mcp add`; `diff-tool setup antigravity` writes the Antigravity MCP config. The MCP server exposes the same operations as the tools `diff_tool_start`, `diff_tool_ready`, `diff_tool_answer`, `diff_tool_reply` and `diff_tool_open`, and it finds or starts the review server for you. This document covers the shell commands.

## Before changing code

Run:

```sh
node /path/to/diff-tool/bin/diff-tool.ts turn start --session SESSION_ID --label "Short task name"
```

If the agent runs in Herdr Core, use its terminal address from `hc ls` as `SESSION_ID`. Otherwise, omit `--session SESSION_ID`.

Record the returned turn ID. If the hook fails, tell the user that an exact turn diff will be unavailable and continue the task normally.

## When work is ready to review

Run:

```sh
node /path/to/diff-tool/bin/diff-tool.ts turn ready TURN_ID
```

Call this explicitly when you consider the changes ready for the user. It prints the captured turn's review link. On a local graphical session, it also attempts to open or focus the browser. Over SSH it prints the link for use with an existing port forward; it does not launch a browser on the remote host. Set `DIFF_TOOL_BROWSER_URL` if the browser is on a different URL than the API (for example, a development UI on port 5173), or `DIFF_TOOL_NO_OPEN=1` to suppress local opening. Do not call ready merely because a command finished.

## When Diff Tool sends a question

A question contains a question ID, selected file and lines, and the user's exact question. Handle that one question without silently combining it with other review items. You may edit code if it helps answer; say what changed. Return the answer with its ID:

```sh
node /path/to/diff-tool/bin/diff-tool.ts answer QUESTION_ID --file /path/to/answer.txt
```

For a short answer, `--text "..."` works. You can also pipe the answer into the command on stdin. For a batch, submit one answer per question ID so each appears under its own inline question. If you do not know why earlier code was written, say so rather than inventing intent.

## When Diff Tool sends a change request

Implement the request in the selected repository and return a concise result with its request ID:

```sh
node /path/to/diff-tool/bin/diff-tool.ts reply REQUEST_ID --file /path/to/reply.txt
```

For a batch, return a reply for each request ID. If a line hash marker is supplied, use it to check that the referenced line has not changed before editing. The review item's ID and original code context remain the durable reference; a short line hash alone is not an edit target.

## Failure behavior

The hook validates that the running service is reviewing the same Git repository. If it fails, still answer in your normal agent conversation and state that the inline review answer or turn capture could not be recorded. Never claim that the browser received an answer unless the hook command succeeded.
