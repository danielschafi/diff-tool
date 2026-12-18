# Diff Tool

Type `/diff-tool` in Pi to review changes in your browser. Ask a question on a line or request a change. Pi receives the feedback in the same conversation and can reply under that line. You do not need Herdr or a separate terminal.

## Install for Pi

Install Node.js 24, Git and Pi. From the Diff Tool checkout, run:

```sh
npm ci
npm run install:pi
```

In an existing Pi session, run `/reload` once. The installation uses this checkout, so keep it in place. After updating the checkout, run `npm ci`, `npm run build`, then `/reload`.

1. Ask Pi to make a change in a Git repository.
2. Type `/diff-tool`. Pi prints a private link and opens the browser. Do not share the link. It lets the browser send instructions to your session.
3. Select **+** beside a line. Ask a question or request a change. Send it now or add it to a batch.
4. Select **Send** to submit feedback. While Pi works, you can cancel queued sends. Drafts stay in the browser workspace until you send them.

Use `/diff-tool all` for all current changes, `/diff-tool branch` for branch changes or `/diff-tool main` to compare with `main`. Dark mode is the default. The theme button saves your choice in this browser for the current server address.

### What Pi captures

In interactive Pi sessions the extension takes a local Git snapshot before and after each task. It includes staged, unstaged and non-ignored untracked files. Git writes objects to the repository without staging files in your index. Keep secrets out of tracked and untracked review files. Edits from other processes in the same worktree also appear in the comparison.

Before the first `/diff-tool`, the extension remembers only the last task that changed files. It starts no browser or server. Opening a review saves that comparison and subsequent changed tasks for the session. If no capture exists, you see the working tree. Use `/diff-tool` again to open the latest changes. After you switch sessions or reload Pi, open a new link to reconnect.

## Optional standalone command

To use the shell command without Pi, run `npm ci`, `npm run build`, then `npm link` in this checkout. If you already built the Pi package, only run `npm link`.

From the repository you want to review, run `diff-tool` in a shell or `!diff-tool` in Pi. The command prints the review URL and opens your default browser. Use `diff-tool --no-open` for the URL alone. Over SSH, the command prints the link without launching a remote browser.

| Command | Review |
| --- | --- |
| `diff-tool` | Latest captured turn for the current Herdr terminal, otherwise the worktree |
| `diff-tool all` | Worktree against HEAD |
| `diff-tool last` | Latest capture for this terminal (local captures outside Herdr), otherwise the worktree |
| `diff-tool branch` | Current branch against its merge base |
| `diff-tool main` | Worktree against `main` or another Git ref |

The launcher reuses a server for the same worktree or starts one on a free local port. Servers started this way stop after 30 minutes without requests or queued feedback. The agent hooks find the port automatically. An explicit `DIFF_TOOL_URL` selects an existing server instead.

When `HC_TERMINAL_ID` is present, the browser selects that terminal if it reports agent status in the same worktree. Otherwise, the browser starts in copy mode. Opening a review does not start turn capture or send any feedback.

## Run the server manually

Requires Node.js 24 and Git. From this checkout:

```sh
npm install
npm run build
DIFF_TOOL_REPO=/absolute/path/to/your/repo npm start
```

Open `http://127.0.0.1:3000`. `DIFF_TOOL_REPO` defaults to the current directory when omitted. For development, use `DIFF_TOOL_REPO=/path/to/repo npm run dev` and open `http://127.0.0.1:5173`.

The default server binds to `127.0.0.1`. To review a repository over SSH, start Diff Tool on that host, then forward its port from the laptop:

```sh
ssh -L 3000:127.0.0.1:3000 user@host
```

Open `http://127.0.0.1:3000` on the laptop. If the local port differs, set `DIFF_TOOL_BROWSER_URL` to the forwarded URL for the agent hook's review link.

## Connect other agents

For Pi, use `/diff-tool` instead of these manual hooks. For another coding agent, give it [the agent hook instructions](integrations/agent-hook/AGENT_INSTRUCTIONS.md). The agent runs the hook commands from the Git worktree that Diff Tool reviews. To link the turn to a Herdr Core terminal, use its address from `hc ls` as `SESSION_ID`. Without Herdr Core, omit `--session` and copy feedback from the browser into the agent chat:

```sh
node /absolute/path/to/diff-tool/bin/diff-tool.ts turn start --session SESSION_ID --label "Task name"
# ...the agent changes code...
node /absolute/path/to/diff-tool/bin/diff-tool.ts turn ready TURN_ID
```

`turn start` records the before state; `turn ready` records the after state and prints a review link. On a local graphical session it also tries to open the browser. The `answer` and `reply` hook commands accept a question or request ID and `--text`, `--file`, or stdin. They allow Diff Tool to place a structured answer under the correct code line. The server must be running before the agent calls the hooks. `DIFF_TOOL_URL` changes the hook's server address when it is not on port 3000.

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
- **Agent turn:** Pi captures the before and after states automatically. Other agents need `turn start` before the work.

For worktree, commit, and branch comparisons, open either ref field to choose a useful default or search local and remote branches, tags, and recent commits. You can also enter any Git ref or commit hash directly.

Pull requests and opening files in an editor are deferred. The current build also leaves isolated reviewer agents, question follow-ups, syntax highlighting, and lazy loading of very large diffs for later. The [product spec](PRODUCT_SPEC.md) records the desired behavior, and the [architecture](ARCHITECTURE.md) explains the design and integration boundaries.

## Update Diff Tool on Nitrogen

Finish any open reviews before you update. The update stops old review servers.

From this checkout in Git Bash on Windows, run:

```sh
bash scripts/update-nitrogen.sh
```

The script builds your local changes and installs them through the `nitrogen` SSH alias. It leaves Herdr, Pi, and the desktop watcher running. In your Herdr Pi session on Nitrogen, run `/reload`, then `/diff-tool`.

## Build a release

```sh
npm ci
npm test
npm pack
```

`npm pack` builds the browser, server, CLI and Pi extension into one archive. To test without publishing, install the archive with `npm install -g ./diff-tool-0.1.0.tgz`. Then run `pi install` with the absolute path of the installed package directory. After publication, users can install the extension directly with `pi install npm:<published-package-name>`.

The Herdr connector tests use a mock `hc`. With Herdr Core running, you can make sure that the live connection works by opening `/api/sessions`. A response with `"available": true` and no sessions means that no terminal matches the worktree.
