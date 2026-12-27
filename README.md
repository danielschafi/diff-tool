# Diff Tool · Alpha

Review Git changes in a native desktop app and send line-level feedback to your coding agent.

## Install

Requires [GitHub CLI](https://cli.github.com/) with `gh auth login`. The installer verifies the SHA-256 checksum and bundles Node.js and the native app.

**macOS (Apple silicon) / Linux (x64, Ubuntu 24.04 Wayland):**

```sh
gh api -H 'Accept: application/vnd.github.raw+json' repos/danielschafi/diff-tool/contents/scripts/install.sh | sh
```

**Windows x64 (PowerShell):**

```powershell
gh api -H 'Accept: application/vnd.github.raw+json' repos/danielschafi/diff-tool/contents/scripts/install.ps1 | Out-String | Invoke-Expression
```

The alpha is unsigned. Close Diff Tool before updating. Check [releases](https://github.com/danielschafi/diff-tool/releases) for published builds, or build from source with `npm run install:local` (requires Git, Node.js 24+, and [native prerequisites](native/README.md)).

## Usage

Run from any Git repository:

```sh
diff-tool          # Latest captured turn, or worktree
diff-tool all      # All worktree changes vs HEAD
diff-tool branch   # Current branch vs merge base
diff-tool main     # Worktree vs main (or any Git ref)
```

For remote reviews, run `diff-tool ssh <host> <path>` or `diff-tool wsl <path> <distro>` (or search `SSH` / `WSL` in the command palette). See [ADVANCED.md](ADVANCED.md#review-over-ssh) for details.

## Controls

| Action | Control |
| --- | --- |
| Command palette (all actions, view toggles, SSH/WSL setup) | `Ctrl+Shift+P` / `⌘⇧P` or **Commands** |
| Filter file names | `Ctrl+F` / `⌘F` |
| Search diff lines | `Ctrl+Shift+F` / `⌘⇧F` |
| Comment on a line | Select line + `C`, or click `+` in gutter |
| View drafts and replies | **Review** pane |
| Send or copy feedback | **Send** (Pi / Herdr Core) or **Copy** / **Copy all** / **Batch** |
| Switch comparison or recipient | Top-bar comparison and recipient menus |

## Agent setup

Setup registers MCP or extension support so agents can capture turns, open `/diff-tool`, and reply under your lines.

| Agent | Setup |
| --- | --- |
| Antigravity | `diff-tool setup antigravity` (MCP + `/diff-tool` skill) |
| Codex | `diff-tool setup codex` (MCP) |
| Pi | `pi install ~/.local/opt/diff-tool` (macOS/Linux), `pi install "$env:LOCALAPPDATA\DiffTool\app"` (Windows), or `pi install .` from a built checkout, then `/reload` and `/diff-tool` |
| Other MCP clients | `diff-tool setup mcp` |
| No MCP | [Manual hook instructions](integrations/agent-hook/AGENT_INSTRUCTIONS.md) |

**Pi** and agents running in [Herdr Core](https://github.com/herdrdev/herdr-core) receive feedback directly. Other agents use copy-paste prompts.

## More

See [ADVANCED.md](ADVANCED.md) for SSH, WSL, source build tips, Herdr Core, LSP symbol docs, security notes, environment variables, and release packaging.
