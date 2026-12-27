# Diff Tool — advanced guide

Quick start and controls live in [README.md](README.md). Each workflow below is split into setup and daily use.

## Standalone CLI

| Command | Review |
| --- | --- |
| `diff-tool` | Latest captured turn for the current Herdr terminal, otherwise the worktree |
| `diff-tool all` | Worktree vs `HEAD` |
| `diff-tool last` | Latest capture for this terminal, otherwise the worktree |
| `diff-tool branch` | Current branch vs merge base |
| `diff-tool main` | Worktree vs `main` (or any Git ref) |
| `diff-tool --no-open` | Print the review URL without opening the app |

- Reuses a server for the same worktree or starts one on a free local port.
- Auto-stops after 30 minutes of inactivity.
- Worktree snapshots use a temporary Git index; your real index stays untouched.
- When `HC_TERMINAL_ID` is set, selects that terminal if it reports agent status in the same worktree; otherwise starts in copy mode.

## Review over SSH

Requires a trusted Linux or macOS host with Git, `tar`, npm registry access, and SSH key login (`ssh dev`). Replace `dev` with your alias or `user@host`. No Rust or display is needed on the host.

### Setup (once, and after upgrading)

1. From your desktop, install the server under `~/.local/share/diff-tool`:

```sh
diff-tool setup ssh dev
```

   Setup asks before downloading missing Node.js 24 and npm (requires `curl` and `sha256sum` or `shasum`). If the host already has Node.js 24+ and npm, you can also search `SSH` in the command palette.

2. Optional: configure agents on the host:

```sh
# Codex
~/.local/bin/diff-tool setup codex

# Pi (then run /reload in Pi)
pi install ~/.local/share/diff-tool/node_modules/diff-tool
```

### Daily use

**From your desktop** (path is relative to remote `$HOME`, or absolute):

```sh
diff-tool ssh dev projects/my-app
diff-tool ssh dev projects/my-app branch   # or last, or a Git ref
```

**From a remote shell or agent:**

1. On your desktop (keep open; press `Ctrl+C` to disconnect):

```sh
diff-tool watch dev
```

2. On the host, run inside the repository:

```sh
~/.local/bin/diff-tool    # or /diff-tool in Pi
```

### Notes

- Only one desktop can watch a remote account at a time.
- Managed SSH servers require a private credential passed over SSH. The printed URL alone cannot open the review.
- Stop any older, unauthenticated servers before using a shared host.

## Review in WSL from Windows

### Setup (once)

1. Install Git, `tar`, Linux Node.js 24+, and npm inside the distribution.
2. Open the Diff Tool command palette (`Ctrl+Shift+P`), search `WSL`, choose the distribution, and start setup. Windows starts the distribution if it is stopped.

### Daily use

From PowerShell, pass the Linux repository path and distribution name:

```powershell
diff-tool wsl /home/me/projects/my-app Ubuntu
```

## Herdr Core direct delivery

### Setup (once)

1. Install [Herdr Core](https://github.com/herdrdev/herdr-core) on the same host as Diff Tool. Ensure `hc` is on `PATH` (or set `DIFF_TOOL_HC_COMMAND`). The standalone `herdr` command does not replace `hc`.
2. Register MCP for your agent so it can capture turns and post replies under your lines:

```sh
diff-tool setup codex         # or: diff-tool setup antigravity
```

### Daily use

1. Start your agent inside `hc` from the repository you want to review:

```sh
hc run --bg --name diff-review pi
hc ls
hc attach diff-review
```

2. Open Diff Tool, select that session in the recipient menu, and click **Send** on drafts.

### Notes

- Only terminals reporting an agent status in the same worktree appear in the list.
- Messages send only when the terminal reports `idle`; queued sends can be cancelled while it is busy.
- Open `/api/sessions` on the running server to verify the live connection (`"available": true`).

## Pi extension

### Setup (once)

```sh
# Alpha (macOS / Linux)
pi install ~/.local/opt/diff-tool

# Alpha (Windows PowerShell)
pi install "$env:LOCALAPPDATA\DiffTool\app"

# Source checkout (after npm run install:local)
pi install .

# Source checkout (build + install in one step)
npm run install:pi
```

Run `/reload` once in any open Pi session. Keep the checkout in place for source installs.

### Daily use

1. Ask Pi to make a change in a Git repository.
2. Run `/diff-tool` (or `/diff-tool all`, `branch`, `main`).

### Notes

- Captures staged, unstaged, and non-ignored untracked files via Git snapshots without modifying your index.
- Before the first `/diff-tool`, only the latest task that changed files is remembered; opening a review keeps subsequent changed tasks for that session.
- After switching sessions or running `/reload`, run `/diff-tool` again to reconnect.
- Edits from other processes in the same worktree appear in the diff. Keep secrets out of reviewed files.

## MCP and manual hooks

### MCP setup

```sh
diff-tool setup antigravity   # writes ~/.gemini/config/mcp_config.json + skill
diff-tool setup codex         # runs codex mcp add (~/.codex/config.toml)
diff-tool setup mcp           # prints stdio command for any other MCP client
```

`diff-tool mcp` exposes `diff_tool_start`, `diff_tool_ready`, `diff_tool_answer`, `diff_tool_reply`, and `diff_tool_open` over stdio. It sends usage instructions during `initialize` and starts or reuses the worktree server on the first tool call. Antigravity marks all five tools eager.

### Manual hooks (no MCP)

Give your agent [integrations/agent-hook/AGENT_INSTRUCTIONS.md](integrations/agent-hook/AGENT_INSTRUCTIONS.md). Run from the Git worktree (use the `hc ls` address for `--session`, or omit it for copy-paste mode):

```sh
node /absolute/path/to/diff-tool/bin/diff-tool.ts turn start --session SESSION_ID --label "Task name"
# ...agent edits files...
node /absolute/path/to/diff-tool/bin/diff-tool.ts turn ready TURN_ID
```

The `answer` and `reply` commands accept a note ID plus `--text`, `--file`, or stdin to place responses under the matching code line. The server must already be running.

## Local symbol documentation (opt-in)

No language server runs by default. Use only in a trusted local worktree with a trusted language server installed outside the repository. Diff Tool does not sandbox it.

### Daily use

Activate your project environment and pass `DIFFTOOL_LSP` with an exact absolute worktree `root`:

```sh
cd /Users/alex/projects/example
DIFFTOOL_LSP='{"root":"/Users/alex/projects/example","executable":"/opt/homebrew/bin/pyright-langserver","args":["--stdio"],"language":"python","extension":"py"}' diff-tool all
```

Hover over a symbol on a current worktree line, or press `F1` / `Shift+F1` to cycle through symbols on the focused line. Press `Esc` to close.

### Notes

- Runs one short stdio session per lookup and sends the file only when the line matches disk.
- Skips token-bearing reviews, historical sources, deletions, submodules, and files over 1 MiB.
- Launch without `DIFFTOOL_LSP` to disable.

## Source build and manual server

### Install from source

Requires Git, Node.js 24+ with npm, and [native compiler prerequisites](native/README.md).

```sh
npm run install:local
```

Prompts before installing Rust via rustup if Cargo is missing (noninteractive shells print manual steps). Links `diff-tool` into npm's global bin directory.

If `diff-tool` still opens an older release on macOS or Linux, check `type -a diff-tool` (`~/.local/bin` can come before npm's link). Run `"$(npm prefix -g)/bin/diff-tool" all` to use the source build directly.

### Run the server manually

```sh
npm install
npm run build
DIFF_TOOL_REPO=/absolute/path/to/repo npm start   # or: npm run dev
```

Open `http://127.0.0.1:3000`. For manual SSH port forwarding without managed SSH setup:

```sh
ssh -L 3000:127.0.0.1:3000 user@host
```

Paste the forwarded review URL into the app. Set `DIFF_TOOL_BROWSER_URL` if the local port differs.

## Environment variables and security

| Variable | Purpose |
| --- | --- |
| `DIFF_TOOL_URL` | Target an existing review server address |
| `DIFF_TOOL_TOKEN` | Token required for mutations on protected servers |
| `DIFF_TOOL_NATIVE_BIN` | Override the auto-detected native binary path |
| `DIFF_TOOL_HC_COMMAND` | Full path to the Herdr Core `hc` executable |
| `DIFF_TOOL_REPO` | Repository path when running the server manually |
| `DIFF_TOOL_BROWSER_URL` | Forwarded URL used in hook review links |
| `DIFFTOOL_LSP` | JSON config enabling opt-in local symbol lookups |

- Treat review links as private credentials; they allow sending instructions to your agent session.

## Release and packaging

### Publish a GitHub alpha

1. Ensure the installer scripts are merged into `main`.
2. Run **Alpha desktop packages** manually in GitHub Actions to verify builds without publishing.
3. Test each platform artifact (local reviews, SSH reviews, agent feedback).
4. Tag and push the tested commit:

```sh
git tag v0.1.0-alpha.N
git push origin v0.1.0-alpha.N
```

The tag workflow publishes a prerelease only after all three platform builds succeed. To test packaging locally, run `npm run build && npm run package:alpha` with a standalone Node.js 24 binary (Homebrew Node may reference external libraries).

### Build an npm package

```sh
npm ci
npm test
npm pack
```

To test locally before publishing, run `npm install -g ./diff-tool-0.1.0.tgz` and then `pi install` with the installed package directory.
