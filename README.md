# Diff Tool

A browser review workspace for coding-agent diffs. Review the files changed in a turn or a Git range, put a question or change request directly under a line, send one item immediately, or collect a batch. Answers returned through the agent hook appear below their questions.

The interface is designed for a laptop screen. It runs beside the repository, so it also works when the coding agent is on a machine reached through SSH.

## Run it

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

## Connect an agent

Install or include [the agent hook instructions](integrations/agent-hook/AGENT_INSTRUCTIONS.md) in the coding agent's setup. The hook is a small command the agent runs from the repository it is editing. Use the Herdr terminal address as `SESSION_ID` when connecting a Herdr session; omit `--session` for a local capture without direct agent sending:

```sh
node /absolute/path/to/diff-tool/bin/diff-tool.ts turn start --session SESSION_ID --label "Task name"
# ...the agent changes code...
node /absolute/path/to/diff-tool/bin/diff-tool.ts turn ready TURN_ID
```

`turn start` records the before state; `turn ready` records the after state and prints a review link. On a local graphical session it also tries to open the browser. The `answer` and `reply` hook commands accept a question or request ID and `--text`, `--file`, or stdin. They allow Diff Tool to place a structured answer under the correct code line. The server must be running before the agent calls the hooks. `DIFF_TOOL_URL` changes the hook's server address when it is not on port 3000.

If `hc` is installed on the same host, Diff Tool discovers Herdr sessions in the reviewed repository and sends selected questions or feedback to the chosen idle session. A busy session holds an explicitly sent item in a cancellable queue. Herdr's terminal API does not provide a reliable structured answer, so the agent answer hook is still needed. Without a connected session, Diff Tool shows a copyable prompt for any individual item or batch.

## Review sources

- **Worktree:** staged, unstaged, and non-ignored untracked files against HEAD or another ref. The snapshot uses a temporary Git index and leaves the real index unchanged.
- **Commit:** a commit against its parent or another ref.
- **Branch:** a branch against the merge base with a chosen base branch or another ref.
- **Agent turn:** captured before and after states. Exact turn review requires `turn start` before the work. If it was missed, review the current worktree instead.

For worktree, commit, and branch comparisons, open either ref field to choose a useful default or search local and remote branches, tags, and recent commits. You can also enter any Git ref or commit hash directly.

Pull requests and opening files in an editor are deferred. The current build also leaves isolated reviewer agents, question follow-ups, syntax highlighting, and lazy loading of very large diffs for later. The [product spec](PRODUCT_SPEC.md) records the desired behavior, and the [architecture](ARCHITECTURE.md) explains the design and integration boundaries.

## Check the build

```sh
npm run build
npm test
```

The Herdr connector has protocol tests with a mock `hc`. It has not been exercised against a live Herdr session in this workspace.
