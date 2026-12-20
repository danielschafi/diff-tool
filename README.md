# Diff Tool

Review Git changes in the native desktop app. Select a line, ask a question, or request a change. Your coding agent receives the feedback and answers under that line.

Requires Node.js 24, Git, and Rust via [rustup](https://rustup.rs/). Works with Pi, OpenAI Codex, Google Antigravity, and any other MCP agent.

## Install

From the Diff Tool checkout, install with one command:

```sh
npm run install:local
```

This installs dependencies, builds the native release binary and TypeScript server/CLI, bundles the binary into `dist/native/`, and links `diff-tool` onto your `PATH`.

Launch a review from any Git repository:

```sh
diff-tool
```

Use `diff-tool all` for all worktree changes, `branch` for the branch, or `main` to compare with `main`.

The launcher finds the bundled native binary automatically. Set `DIFF_TOOL_NATIVE_BIN` to an absolute path only if you want to override which binary opens.

See [native/README.md](native/README.md) for macOS and Windows build prerequisites and development checks.

## Antigravity

After `npm run install:local`:

```sh
diff-tool setup antigravity
```

This writes the MCP server into `~/.gemini/config/mcp_config.json` and installs the `/diff-tool` skill at `~/.gemini/config/skills/diff-tool/SKILL.md`. Check registration with `agy mcp list`. Restart Antigravity or run `/mcp`, then use `/diff-tool` in any Git repository workspace. Review in the native app and paste the feedback into the chat.

## Codex

After `npm run install:local`:

```sh
diff-tool setup codex
```

This registers Diff Tool with the Codex CLI. Start a new Codex session in a Git repository and ask for a change. Codex captures the turn and posts the review link when the work is ready. Review in the native app, copy the feedback into the Codex chat, and Codex answers under the right line.

## Pi

From the Diff Tool checkout:

```sh
npm run install:pi
```

Run `/reload` once in an open Pi session. Keep the checkout in place.

1. Ask Pi to make a change in a Git repository.
2. Type `/diff-tool`. Pi prints a private link and opens the native app.
3. Select **+** beside a line. Ask a question or request a change. Send it now or add it to a batch.
4. Pi receives the feedback in the same conversation and replies under that line.

Use `/diff-tool all` for all worktree changes, `branch` for the branch, or `/diff-tool main` to compare with `main`.

## Other agents

- **Any MCP client:** `diff-tool setup mcp` prints the server command to register.
- **Agents without MCP:** use the [manual hook instructions](integrations/agent-hook/AGENT_INSTRUCTIONS.md).
- **Direct delivery without copy-paste:** run the agent in [Herdr Core](https://github.com/herdrdev/herdr-core) on the same host. The app sends feedback straight to the terminal.

## How feedback travels

- **Pi:** direct, inside the session.
- **Codex, Antigravity, other MCP agents:** the app shows a copyable prompt. Paste it into the agent chat. The prompt names each item's file, exact lines, selected code, and ID, so the agent answers under the right line.

Without Herdr Core there is no push channel into Codex or Antigravity, so the paste is the transport. Pi and Herdr deliver directly.

## Notes

- The review link lets the app send instructions to your agent session. Do not share it.
- Pi snapshots the worktree before and after each task. The review shows that task's exact changes. Keep secrets out of reviewed files.
- `DIFF_TOOL_TOKEN` protects mutations when the server requires a token.
- `DIFF_TOOL_NATIVE_BIN` overrides the auto-detected native binary path.

Details live in [ADVANCED.md](ADVANCED.md): standalone CLI, manual server, SSH, capture rules, Herdr, review sources, release build.
