# Diff Tool — advanced details

Quick start and agent setup live in the [README](README.md). This page keeps the operational detail.

## What Pi captures

In interactive Pi sessions the extension takes a local Git snapshot before and after each task. It includes staged, unstaged and non-ignored untracked files. Git writes objects to the repository without staging files in your index. Keep secrets out of tracked and untracked review files. Edits from other processes in the same worktree also appear in the comparison.

Before the first `/diff-tool`, the extension remembers only the last task that changed files. It starts no browser or server. Opening a review saves that comparison and subsequent changed tasks for the session. If no capture exists, you see the working tree. Use `/diff-tool` again to open the latest changes. After you switch sessions or reload Pi, open a new link to reconnect.

## Standalone command

To use the shell command without Pi, run `npm ci`, `npm run build`, then `npm link` in this checkout. If you already built the Pi package, only run `npm link`.

From the repository you want to review, run `diff-tool` in a shell or `!diff-tool` in Pi. The command prints the review URL and opens the native app. Use `diff-tool --no-open` for the URL alone. See [Review over SSH](README.md#review-over-ssh) for automatic forwarding.

| Command | Review |
| --- | --- |
| `diff-tool` | Latest captured turn for the current Herdr terminal, otherwise the worktree |
| `diff-tool all` | Worktree against HEAD |
| `diff-tool last` | Latest capture for this terminal (local captures outside Herdr), otherwise the worktree |
| `diff-tool branch` | Current branch against its merge base |
| `diff-tool main` | Worktree against `main` or another Git ref |

The launcher reuses a server for the same worktree or starts one on a free local port. Servers started this way stop after 30 minutes without requests or queued feedback. The agent hooks find the port automatically. An explicit `DIFF_TOOL_URL` selects an existing server instead.

When `HC_TERMINAL_ID` is present, the browser selects that terminal if it reports agent status in the same worktree. Otherwise, the browser starts in copy mode. Opening a review does not start turn capture or send any feedback.

## Local symbol documentation (opt-in)

Diff Tool starts no language server by default. Use only a trusted local worktree and an installed, trusted language server. The server can read project files and run its own plugins. Diff Tool does not sandbox it.

For Python, activate your project environment. Point `executable` at your installed `pyright-langserver` outside the repository. Set `root` to the exact absolute worktree path, including the linked worktree name if applicable.

```sh
cd /Users/alex/projects/example
DIFFTOOL_LSP='{"root":"/Users/alex/projects/example","executable":"/opt/homebrew/bin/pyright-langserver","args":["--stdio"],"language":"python","extension":"py"}' diff-tool all
```

Hover over `linspace` in `np.linspace` on a current worktree line. Or focus the diff and move between lines with the arrow keys. Press **F1** or **Shift+F1** to cycle through symbols on that line. Press **Escape** to close documentation.

Diff Tool runs one short stdio session per lookup after a brief pause. It sends the local file only when the displayed line matches disk. It skips token-bearing reviews, historical sources, deletions, submodules, and files over 1 MiB. A missing server or a six-second timeout leaves the diff usable. Launch without `DIFFTOOL_LSP` to disable lookups.

## Run the server manually

Requires Node.js 24 and Git. From this checkout:

```sh
npm install
npm run build
DIFF_TOOL_REPO=/absolute/path/to/your/repo npm start
```

Open `http://127.0.0.1:3000`. `DIFF_TOOL_REPO` defaults to the current directory when omitted. For development, use `DIFF_TOOL_REPO=/path/to/repo npm run dev`.

The default server binds to `127.0.0.1`. To review a repository over SSH, start Diff Tool on that host, then forward its port from the laptop:

```sh
ssh -L 3000:127.0.0.1:3000 user@host
```

Paste the forwarded review URL into the desktop app. If the local port differs, set `DIFF_TOOL_BROWSER_URL` to the forwarded URL for the agent hook's review link.

## Manual agent hook without MCP

For Pi, use `/diff-tool` instead of these manual hooks. For another coding agent that runs shell commands, give it [the agent hook instructions](integrations/agent-hook/AGENT_INSTRUCTIONS.md). The agent runs the hook commands from the Git worktree that Diff Tool reviews. To link the turn to a Herdr Core terminal, use its address from `hc ls` as `SESSION_ID`. Without Herdr Core, omit `--session` and copy feedback from the browser into the agent chat:

```sh
node /absolute/path/to/diff-tool/bin/diff-tool.ts turn start --session SESSION_ID --label "Task name"
# ...the agent changes code...
node /absolute/path/to/diff-tool/bin/diff-tool.ts turn ready TURN_ID
```

`turn start` records the before state; `turn ready` records the after state and prints a review link. On a local graphical session it also tries to open the browser. The `answer` and `reply` hook commands accept a question or request ID and `--text`, `--file`, or stdin. They allow Diff Tool to place a structured answer under the correct code line. The server must be running before the agent calls the hooks. `DIFF_TOOL_URL` changes the hook's server address when it is not on port 3000.

## MCP server notes

`diff-tool mcp` runs the same operations as an MCP stdio server: `diff_tool_start`, `diff_tool_ready`, `diff_tool_answer`, `diff_tool_reply` and `diff_tool_open`. The server sends its own usage instructions to the agent during initialize, so no rules file is required. The first tool call finds the review server for the worktree, or starts one on a free local port. Set `DIFF_TOOL_URL` or `DIFF_TOOL_TOKEN` in the server environment when the service needs them.

`diff-tool setup codex` registers the server through `codex mcp add` and writes `~/.codex/config.toml`. `diff-tool setup antigravity` merges the server entry into `~/.gemini/config/mcp_config.json`, keeping existing servers, and marks the five tools eager so Antigravity registers them upfront. Both commands fall back to printed instructions when the client or its config is unavailable.

## Herdr direct delivery

For direct delivery, run the agent in [Herdr Core](https://github.com/herdrdev/herdr-core) on the same host as Diff Tool. The standalone `herdr` command does not replace `hc`. For example, from the worktree you want to review:

```sh
hc run --bg --name diff-review pi
hc ls
hc attach diff-review
```

In the browser, select that session before you send feedback. Diff Tool lists only terminals that report an agent status. It sends only when the selected terminal reports `idle`. You can cancel queued feedback while the terminal is busy. The agent still calls `answer` or `reply` to put the response under the right line.

If the server cannot find `hc`, set `DIFF_TOOL_HC_COMMAND` to the full path to the `hc` executable before you start Diff Tool.

## Review sources

- **Worktree:** staged, unstaged, and non-ignored untracked files against HEAD or another ref. The snapshot uses a temporary Git index and leaves the real index unchanged.
- **Commit:** a commit against its parent or another ref.
- **Branch:** a branch against the merge base with a chosen base branch or another ref.
- **Agent turn:** Pi captures the before and after states automatically. Other agents capture turns through the MCP tools or the `turn start` hook.

For worktree, commit, and branch comparisons, open either ref field to choose a useful default or search local and remote branches, tags, and recent commits. You can also enter any Git ref or commit hash directly.

Pull requests and opening files in an editor are deferred. The current build also leaves isolated reviewer agents, question follow-ups, syntax highlighting, and lazy loading of very large diffs for later.

## Publish a GitHub alpha

1. Merge the installer scripts into `main`. The GitHub CLI reads them from the default branch.
2. Run **Alpha desktop packages** manually in GitHub Actions. This builds artifacts without publishing them.
3. Test each artifact on its target desktop. Check local reviews, SSH reviews, and agent feedback.
4. Tag the tested commit with `git tag v0.1.0-alpha.1`. Choose a new number for each release.
5. Push that tag with `git push origin v0.1.0-alpha.1`.

The tag workflow publishes a GitHub prerelease only after all three platform builds succeed. Installers select the newest published alpha. They check the archive against its release checksum. This detects corruption, not a compromised release account.

To test packaging locally, run `npm run build` and `npm run package:alpha` with an official standalone Node.js 24 binary. Homebrew Node can depend on libraries outside the archive.

## Build an npm package

```sh
npm ci
npm test
npm pack
```

`npm pack` builds the desktop app, server, CLI and Pi extension into one archive. To test without publishing, install the archive with `npm install -g ./diff-tool-0.1.0.tgz`. Then run `pi install` with the absolute path of the installed package directory. After publication, users can install the extension directly with `pi install npm:<published-package-name>`.

The Herdr connector tests use a mock `hc`. With Herdr Core running, you can make sure that the live connection works by opening `/api/sessions`. A response with `"available": true` and no sessions means that no terminal matches the worktree.
