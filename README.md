# Diff Tool · Alpha

Review Git changes in the native desktop app. Select a line, ask a question, or request a change. Your coding agent receives the feedback and answers under that line.

## Install or update the alpha

These commands need a [published alpha](https://github.com/danielschafi/diff-tool/releases) and access to this private repository. Until the first release, [build from source](#build-from-source).

Install [GitHub CLI](https://cli.github.com/). Run `gh auth login` once. The installer downloads the latest alpha and checks its SHA-256 checksum. It includes Node.js and the native app. You don't need Cargo or a checkout.

**macOS (Apple silicon) or Linux (x64, Ubuntu 24.04 with Wayland):**

```sh
gh api -H 'Accept: application/vnd.github.raw+json' repos/danielschafi/diff-tool/contents/scripts/install.sh | sh
```

**Windows x64 (PowerShell):**

```powershell
gh api -H 'Accept: application/vnd.github.raw+json' repos/danielschafi/diff-tool/contents/scripts/install.ps1 | Out-String | Invoke-Expression
```

The alpha is unsigned. Close Diff Tool before updating. If your shell cannot find `diff-tool`, follow the installer's PATH instructions.

Launch a review from any Git repository:

```sh
diff-tool
```

Use `diff-tool all` for all worktree changes, `branch` for the branch, or `main` to compare with `main`.

The launcher finds the bundled native binary automatically. Set `DIFF_TOOL_NATIVE_BIN` to an absolute path only if you want to override which binary opens.

## Review controls

Select **More context** in a hunk header to show up to 20 unchanged lines on each side. Select **Less context** to collapse it. Use **View → Show 20 context lines** to expand the whole review instead.

Select **Commands** or press **Ctrl+Shift+P** to search commands. On Mac, **⌘⇧P** also works. Use the arrow keys to select a command. Press **Enter** to run it or **Esc** to dismiss the menu.

**Search in files** (**Ctrl+Shift+F** or **⌘⇧F**) searches all lines in the current diff, including removed lines. Press **Enter** to find the next matching line. Select **Previous** to go back. **Ctrl+F** or **⌘F** filters file names instead.

Open the comparison menu (usually **Worktree**) to refresh **Captured turns** for the selected session. Choose a turn to inspect its changes. Use the separate recipient menu to choose where feedback goes. During live worktree updates, a file marked as reviewed keeps its checkmark while its patch stays the same. A changed patch needs another review.

The **Review** button counts new replies. Select a linked reply to return to its code or use **Mark read** to stay in the pane. Drag the left edge of the pane to adjust its width. Use **Hide** on a reply to put it away locally. A changed reply appears again.

Run **Hide answered threads** to hide answered questions and requests in the current review. Diff Tool remembers hidden threads locally across restarts. Drafts and unanswered requests stay visible. Run **Restore hidden threads** to show hidden threads for this repository again.

On Mac, **⌘W** closes the window and **⌘Q** quits Diff Tool.

Select a line and press **C** to ask a question or request a change. **Save draft** keeps feedback local to the review until you explicitly copy or send it. Open **Review** to see your drafts and agent responses together. Select a question or its location to jump back to the code. On narrow windows the pane replaces the diff until you select a location or close it.

Use **Edit**, **Delete** or **Copy** on an individual draft. Use **Undo delete** to restore the most recently deleted draft in this review. Copy the restored draft again before pasting it into a CLI because it has a new note ID. For a connected Pi target, **Preview send** lets you check the recipient and prompt before sending. For a manual workflow, paste the copied prompt into your agent's CLI. Replies appear under the originating note.

**Copy all** copies saved drafts that match the current code as one prompt. Drafts without a reliable location stay under **Earlier code** and require explicit inclusion in **Batch**. For a subset, open **Batch**, select drafts, and choose **Copy selected**. Copying leaves the drafts unchanged and sends nothing.

## Review in WSL from Windows

1. Install Git, `tar`, Linux Node.js 24+, and npm in the distribution.
2. Open the command menu in Diff Tool and search for `WSL`.
3. Choose the distribution and start setup. Windows starts the distribution if it is stopped.
4. Open the review from PowerShell with the Linux repository path and distribution name:

```powershell
diff-tool wsl /home/me/projects/my-app Ubuntu
```

## Review over SSH

Use a trusted Linux or macOS host with Git, `tar`, and SSH key login. Check `ssh dev` first. Replace `dev` with your SSH alias or `user@host`.

To install the server from the app, search for `SSH` in the command menu. The host needs Node.js 24+ and npm for setup from the app.

**From your desktop**, give Diff Tool the remote repository path:

```sh
diff-tool ssh dev projects/my-app
```

Paths start in the remote home directory. Absolute paths work too. Append `branch`, `last`, or a Git ref to change the comparison.

**From a remote shell or agent**, start the watcher on your desktop:

```sh
diff-tool setup ssh dev
```

Run `~/.local/bin/diff-tool` inside the remote repository. For Codex, run `~/.local/bin/diff-tool setup codex` on the host. For Pi, run `pi install ~/.local/share/diff-tool/node_modules/diff-tool` on the host, then `/reload` and `/diff-tool` in Pi.

Keep the desktop terminal open during reviews. Press Ctrl+C to disconnect. Use `diff-tool watch dev` to reconnect. Repeat `diff-tool setup ssh dev` after upgrading.

`diff-tool ssh` and `diff-tool setup ssh` install the server under `~/.local/share/diff-tool` on first use. Only one desktop can watch a remote account at a time. The host needs npm registry access. Setup asks before downloading missing Node.js 24 and npm. That download requires `curl` and `sha256sum` or `shasum`. The host needs neither Rust nor a display.

Managed SSH servers require a private credential for every request. Diff Tool passes it to the desktop through SSH. The printed remote link alone cannot open the review. Stop any older, unauthenticated servers before using a shared host.

## Build from source

Install Git and Node.js 24+ with npm. See [native/README.md](native/README.md) for compiler prerequisites. From the checkout, run:

```sh
npm run install:local
```

The installer asks before downloading Rust through rustup if Cargo is missing. Noninteractive sessions print manual steps instead. The build links `diff-tool` into npm’s global bin directory.

If `diff-tool all` still opens an older version on macOS or Linux, run `type -a diff-tool`. The shell uses the first match. A GitHub release in `~/.local/bin` can come before npm’s link. To use the source build without removing the release, run `"$(npm prefix -g)/bin/diff-tool" all` from the repository you want to review.

## Antigravity

After installation:

```sh
diff-tool setup antigravity
```

This writes the MCP server into `~/.gemini/config/mcp_config.json` and installs the `/diff-tool` skill at `~/.gemini/config/skills/diff-tool/SKILL.md`. Check registration with `agy mcp list`. Restart Antigravity or run `/mcp`, then use `/diff-tool` in any Git repository workspace. Review in the native app and paste the feedback into the chat.

## Codex

After installation:

```sh
diff-tool setup codex
```

This registers Diff Tool with the Codex CLI. Start a new Codex session in a Git repository and ask for a change. Codex captures the turn and posts the review link when the work is ready. Review in the native app, copy the feedback into the Codex chat, and Codex answers under the right line.

## Pi

For the alpha, run `pi install ~/.local/opt/diff-tool` on macOS or Linux. On Windows, run `pi install "$env:LOCALAPPDATA\DiffTool\app"` in PowerShell.

For a source installation, run `npm run install:pi` in the checkout. Keep the checkout in place.

Run `/reload` once in an open Pi session.

1. Ask Pi to make a change in a Git repository.
2. Type `/diff-tool`. Pi prints a private link and opens the native app.
3. Hover over a line. Select **+** to the left of the line numbers. Ask a question or request a change. Send it now or add it to a batch.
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
