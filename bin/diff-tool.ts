#!/usr/bin/env node

import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { desktopLink, openBrowser, runningServer, worktree } from './launch.ts';
import { api, friendlyError, openReviewUrl, readyTurn, respondNote, shareReview, startTurn } from './hook-api.ts';
import { listenForReviews, watchHost } from './remote.ts';

const help = `Diff Tool agent hook

Usage:
  diff-tool [open] [all | branch | last | REF] [--no-open]
  diff-tool ssh SSH_ALIAS REPO [all | branch | last | REF]
  diff-tool setup ssh SSH_ALIAS    Install the remote server and start watching
  diff-tool wsl /PATH/TO/REPO [DISTRO]   Open a WSL review from Windows
  diff-tool watch SSH_ALIAS        Reconnect to a configured host
  diff-tool health
  diff-tool turn start [--session ID] [--label TEXT]
  diff-tool turn ready TURN_ID
  diff-tool answer QUESTION_ID [--text TEXT | --file PATH]
  diff-tool reply REQUEST_ID [--text TEXT | --file PATH]
  diff-tool mcp
  diff-tool setup [codex | antigravity | mcp]

For answer and reply, omit --text and --file to read UTF-8 text from stdin.
Set DIFF_TOOL_URL to the running service (default http://127.0.0.1:3000).
Set DIFF_TOOL_TOKEN if the service requires X-Diff-Tool-Token.
Set DIFF_TOOL_BROWSER_URL if the browser uses a different URL than the API.
Set DIFF_TOOL_NO_OPEN=1 to suppress automatic browser opening on turn ready.
Run the hook from the repository being reviewed.

diff-tool mcp runs the same operations as an MCP server for coding agents.
diff-tool setup prints the configuration for Codex, Antigravity, or any MCP client.
`;

function parseOptions(args: string[], allowed: Set<string>): { positional: string[]; options: Map<string, string> } {
  const positional: string[] = [];
  const options = new Map<string, string>();
  for (let index = 0; index < args.length; index++) {
    const item = args[index];
    if (!item.startsWith('--')) {
      positional.push(item);
      continue;
    }
    if (!allowed.has(item)) throw new Error(`Unknown option ${item}`);
    if (options.has(item)) throw new Error(`Option ${item} was supplied twice`);
    const value = args[++index];
    if (!value || value.startsWith('--')) throw new Error(`${item} requires a value`);
    options.set(item, value);
  }
  return { positional, options };
}

async function inputText(options: Map<string, string>): Promise<string> {
  if (options.has('--text') && options.has('--file')) {
    throw new Error('Use only one of --text or --file');
  }
  let value: string;
  if (options.has('--text')) {
    value = options.get('--text')!;
  } else if (options.has('--file')) {
    value = readFileSync(resolve(options.get('--file')!), 'utf8');
  } else {
    if (process.stdin.isTTY) throw new Error('Provide --text, --file, or pipe text on stdin');
    const chunks: Uint8Array[] = [];
    for await (const chunk of process.stdin) chunks.push(Buffer.from(chunk));
    value = Buffer.concat(chunks).toString('utf8');
  }
  if (!value.trim()) throw new Error('Answer or reply must contain text');
  if (Buffer.byteLength(value, 'utf8') > 1_000_000) throw new Error('Answer or reply is too large (maximum 1 MB)');
  return value.trim();
}

function announceReview(url: string, noOpen = false): void {
  const link = process.env.DIFF_TOOL_SSH_DIRECT === '1' ? desktopLink(new URL(url)).href : url;
  process.stdout.write(`${link}\n`);
  shareReview(url, noOpen);
}

async function openReview(args: string[]) {
  const modes = args.filter(arg => arg !== '--no-open');
  if (modes.length > 1 || modes[0]?.startsWith('-')) throw new Error(help);
  const mode = modes[0];
  const review = await openReviewUrl(mode);
  if (mode === 'last' && !review.usedTurn) process.stderr.write('No captured turn. Showing the worktree.\n');
  announceReview(review.url, args.includes('--no-open'));
}

async function main(args: string[]): Promise<void> {
  if (args[0] === '--help' || args[0] === 'help') {
    process.stdout.write(help);
    return;
  }
  const command = args[0];
  if (command === 'ssh') {
    if (!args[2] || args.length > 4 || args[3]?.startsWith('-')) throw new Error('Usage: diff-tool ssh SSH_ALIAS REPO [MODE]');
    const { setupSsh, remoteReview } = await import('./ssh-setup.ts');
    await setupSsh(args[1], true);
    return watchHost(args[1], openBrowser, remoteReview(args[1], args[2], args[3]));
  }
  if (command === 'wsl') {
    if (!args[1] || args.length > 3) throw new Error('Usage: diff-tool wsl /PATH/TO/REPO [DISTRO]');
    const { wslReview } = await import('./ssh-setup.ts');
    return wslReview(args[1], args[2] ?? '', openBrowser);
  }
  if (command === 'watch') return watchHost(args[1] || '', openBrowser);
  if (command === 'listen') return listenForReviews();
  if (command === 'mcp') {
    const { runMcpServer } = await import('./mcp.ts');
    return runMcpServer();
  }
  if (command === 'install-server') {
    const { setupSsh, setupWsl } = await import('./ssh-setup.ts');
    if (args[1] === 'ssh' && args.length === 3) return setupSsh(args[2]);
    if (args[1] === 'wsl' && args.length <= 3) return setupWsl(args[2]);
    throw new Error('Usage: diff-tool install-server ssh HOST | wsl [DISTRO]');
  }
  if (command === 'setup') {
    if (args[1] === 'ssh') {
      if (args.length !== 3) throw new Error('Usage: diff-tool setup ssh SSH_ALIAS');
      const { setupSsh } = await import('./ssh-setup.ts');
      await setupSsh(args[2]);
      return watchHost(args[2], openBrowser);
    }
    const { printSetup } = await import('./setup.ts');
    return printSetup(args[1], fileURLToPath(import.meta.url));
  }
  if (!['health', 'turn', 'answer', 'reply'].includes(command)) {
    return openReview(command === 'open' ? args.slice(1) : args);
  }
  if (!process.env.DIFF_TOOL_URL) {
    try {
      const running = await runningServer(worktree());
      if (running) process.env.DIFF_TOOL_URL = running;
    } catch { /* Preserve the standalone health check outside Git. */ }
  }
  if (command === 'health') {
    const result = await api('/api/health');
    process.stdout.write(`${JSON.stringify(result)}\n`);
    return;
  }

  if (command === 'turn' && args[1] === 'start') {
    const { positional, options } = parseOptions(args.slice(2), new Set(['--session', '--label']));
    if (positional.length) throw new Error('turn start takes no positional arguments');
    const id = await startTurn({ session: options.get('--session'), label: options.get('--label') });
    process.stdout.write(`${id}\n`);
    return;
  }
  if (command === 'turn' && args[1] === 'ready') {
    const { positional } = parseOptions(args.slice(2), new Set());
    if (positional.length !== 1) throw new Error('Usage: diff-tool turn ready TURN_ID');
    const turn = await readyTurn(positional[0]);
    process.stdout.write(`${turn.id} ready\n`);
    try {
      announceReview(turn.url);
    } catch (error) {
      process.stderr.write(`Review link unavailable: ${friendlyError(error)}\n`);
    }
    return;
  }
  if (command === 'answer' || command === 'reply') {
    const { positional, options } = parseOptions(args.slice(1), new Set(['--text', '--file']));
    if (positional.length !== 1) throw new Error(`Usage: diff-tool ${command} NOTE_ID [--text TEXT | --file PATH]`);
    const content = await inputText(options);
    const id = await respondNote(command, positional[0], content);
    process.stdout.write(`${command} recorded for ${id}\n`);
    return;
  }
  throw new Error(`Unknown command.\n\n${help}`);
}

main(process.argv.slice(2)).catch(error => {
  process.stderr.write(`diff-tool: ${friendlyError(error)}\n`);
  process.exitCode = 1;
});
