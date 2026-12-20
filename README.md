# Diff Tool

Review Git changes in your browser. Select a line, ask a question or request a change. Your coding agent receives the feedback and answers under that line.

Requires Node.js 24 and Git. Works with Pi, OpenAI Codex, Google Antigravity, and any other MCP agent.

## Pi

From the Diff Tool checkout:

```sh
npm ci
npm run install:pi
```

Run `/reload` once in an open Pi session. Keep the checkout in place.

1. Ask Pi to make a change in a Git repository.
2. Type `/diff-tool`. Pi prints a private link and opens your browser.
3. Select **+** beside a line. Ask a question or request a change. Send it now or add it to a batch.
4. Pi receives the feedback in the same conversation and replies under that line.

Use `/diff-tool all` for all worktree changes, `branch` for the branch, or `/diff-tool main` to compare with `main`.

## Codex

From the same checkout, after `npm ci` and `npm run build` once:

```sh
node bin/diff-tool.ts setup codex
```

One command: it registers Diff Tool with the Codex CLI. Start a new Codex session in a Git repository and ask for a change. Codex captures the turn and posts the review link when the work is ready. Review in the browser, copy the feedback into the Codex chat, and Codex answers under the right line.

## Antigravity

```sh
node bin/diff-tool.ts setup antigravity
```

One command: it writes the MCP server into `~/.gemini/config/mcp_config.json`. Restart Antigravity, then work in a Git repository workspace. Review in the browser and paste the feedback into the chat.

## Other agents

- **Any MCP client:** `node bin/diff-tool.ts setup mcp` prints the server command to register.
- **Agents without MCP:** use the [manual hook instructions](integrations/agent-hook/AGENT_INSTRUCTIONS.md).
- **Direct delivery without copy-paste:** run the agent in [Herdr Core](https://github.com/herdrdev/herdr-core) on the same host. The browser sends feedback straight to the terminal.

## How feedback travels

- **Pi:** direct, inside the session.
- **Codex, Antigravity, other MCP agents:** the browser shows a copyable prompt. Paste it into the agent chat. The prompt names each item's file, exact lines, selected code, and ID, so the agent answers under the right line.

Without Herdr Core there is no push channel into Codex or Antigravity, so the paste is the transport. Pi and Herdr deliver directly.

## Notes

- The review link lets the browser send instructions to your agent session. Do not share it.
- Pi snapshots the worktree before and after each task. The review shows that task's exact changes. Keep secrets out of reviewed files.
- `DIFF_TOOL_TOKEN` protects mutations when the server requires a token.

Details live in [ADVANCED.md](ADVANCED.md): standalone CLI, manual server, SSH, capture rules, Herdr, review sources, release build.
