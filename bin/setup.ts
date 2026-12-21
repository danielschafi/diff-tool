import { spawn, type ChildProcess } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join } from 'node:path';

type Json = Record<string, unknown>;
type Out = (text: string) => void;

const node = process.execPath;
const antigravityConfig = join('.gemini', 'config', 'mcp_config.json');
const antigravitySkill = join('.gemini', 'config', 'skills', 'diff-tool', 'SKILL.md');
const antigravitySkillContent = `---
name: diff-tool
description: Open a Diff Tool review for the current Git worktree.
---

Call the \`diff_tool_open\` MCP tool immediately.
Pass any user argument as \`mode\` (\`all\`, \`branch\`, \`last\`, or a Git ref).
`;

function antigravityEntry(script: string): Json {
  return {
    command: node,
    args: [script, 'mcp'],
    tools: {
      diff_tool_start: { eager: true },
      diff_tool_ready: { eager: true },
      diff_tool_answer: { eager: true },
      diff_tool_reply: { eager: true },
      diff_tool_open: { eager: true },
    },
  };
}

/** Run one client CLI and fail with its combined output when it exits nonzero. */
function runCli(command: string, args: string[]): Promise<string> {
  return new Promise((resolve, reject) => {
    const child: ChildProcess = spawn(command, args, { windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] });
    let output = '';
    child.stdout?.on('data', chunk => { output += chunk; });
    child.stderr?.on('data', chunk => { output += chunk; });
    child.once('error', error => reject(error));
    child.once('close', code => {
      if (code === 0) resolve(output);
      else reject(new Error(output.trim() || `${command} exited with code ${code}`));
    });
  });
}

async function setupCodex(script: string, out: Out): Promise<void> {
  try {
    const output = await runCli('codex', ['mcp', 'add', 'diff-tool', '--', node, script, 'mcp']);
    out(`Configured Diff Tool for OpenAI Codex.

Server: ${JSON.stringify(node)} ${JSON.stringify(script)} mcp
${output.trim() ? `codex: ${output.trim()}\n` : ''}
Start a new Codex session in a Git repository and ask for a change. Codex captures the turn and posts the review link when the work is ready. Review in the browser, copy the feedback into the Codex chat, and Codex answers each item by ID.

Check the registration any time with: codex mcp list`);
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    if (/already|exists|duplicate/i.test(message)) {
      out('Codex already has a server named diff-tool. Remove it with codex mcp remove diff-tool, then run this setup again to reconfigure.');
      return;
    }
    out(`Could not run the Codex CLI: ${message}

Add the server by hand once Codex is installed:

codex mcp add diff-tool -- ${JSON.stringify(node)} ${JSON.stringify(script)} mcp

Or add this block to ~/.codex/config.toml:

[mcp_servers.diff-tool]
command = ${JSON.stringify(node)}
args = [${JSON.stringify(script)}, "mcp"]

Then start a Codex session in a Git repository. Codex captures each turn and posts the review link when the work is ready.`);
  }
}

async function setupAntigravity(script: string, out: Out): Promise<void> {
  const file = join(homedir(), antigravityConfig);
  const manual = `Add the server by hand. Merge this block into ${file}:

{
  "mcpServers": {
    "diff-tool": ${JSON.stringify(antigravityEntry(script), null, 2).replace(/\n/g, '\n  ')}
  }
}`;
  let config: Json = {};
  if (existsSync(file)) {
    const raw = readFileSync(file, 'utf8');
    if (raw.trim()) {
      try {
        config = JSON.parse(raw) as Json;
      } catch {
        out(`Did not touch ${file}: it is not valid JSON.\n\n${manual}`);
        return;
      }
      if (typeof config !== 'object' || config === null || Array.isArray(config)) {
        out(`Did not touch ${file}: its top level is not a JSON object.\n\n${manual}`);
        return;
      }
    }
  }
  if (config.mcpServers === undefined) config.mcpServers = {};
  else if (typeof config.mcpServers !== 'object' || config.mcpServers === null || Array.isArray(config.mcpServers)) {
    out(`Did not touch ${file}: mcpServers is not a JSON object.\n\n${manual}`);
    return;
  }
  const servers = config.mcpServers as Json;
  const replaced = 'diff-tool' in servers;
  servers['diff-tool'] = antigravityEntry(script);
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, `${JSON.stringify(config, null, 2)}\n`, { mode: 0o600 });
  const skillFile = join(homedir(), antigravitySkill);
  mkdirSync(dirname(skillFile), { recursive: true });
  writeFileSync(skillFile, antigravitySkillContent, { mode: 0o644 });
  out(`Configured Diff Tool for Google Antigravity.

Config: ${file}${replaced ? ' (replaced the existing diff-tool entry)' : ''}
Skill: ${skillFile}
Server: ${JSON.stringify(node)} ${JSON.stringify(script)} mcp

Next:
1. Restart Antigravity, or run /mcp in the Antigravity CLI to reconnect.
2. Work in a Git repository workspace and run /diff-tool (or ask for a change). The agent opens the native desktop app.
3. Review in the native app, copy the feedback into the chat. The agent answers each item by ID.`);
}

/** Configure one coding agent, or print the overview. */
export async function printSetup(target: string | undefined, entry: string): Promise<void> {
  const script = realpathSync(entry);
  const out: Out = text => process.stdout.write(`${text}\n`);

  if (target === 'codex') return setupCodex(script, out);
  if (target === 'antigravity') return setupAntigravity(script, out);
  if (target === 'mcp') {
    out(`Diff Tool MCP server

Command: ${JSON.stringify(node)} ${JSON.stringify(script)} mcp
Transport: stdio.

The server exposes diff_tool_start, diff_tool_ready, diff_tool_answer, diff_tool_reply and diff_tool_open. Run it from a Git worktree, or set your client's cwd option to one. The first tool call finds a review server for that worktree, or starts one.

Set DIFF_TOOL_URL when the review service runs on another address, and DIFF_TOOL_TOKEN when it requires one. The MCP instructions field tells the agent when to call each tool.`);
    return;
  }
  if (target) throw new Error(`Unknown setup target "${target}". Use codex, antigravity, or mcp.`);

  out(`Connect coding agents to Diff Tool

Each command configures the agent in one step:
  diff-tool setup codex         runs codex mcp add
  diff-tool setup antigravity   writes ~/.gemini/config/mcp_config.json
  diff-tool setup mcp           prints the server command for any other MCP client

MCP server command: ${JSON.stringify(node)} ${JSON.stringify(script)} mcp

After setup, the agent captures each coding turn with diff_tool_start and posts a review link with diff_tool_ready. Review in the browser, copy the feedback into the agent chat, and the agent answers each item by ID.
For Pi, keep using /diff-tool; the Pi extension receives the feedback directly.`);
}
