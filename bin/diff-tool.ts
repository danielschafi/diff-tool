#!/usr/bin/env node

import { readFileSync, realpathSync } from 'node:fs';
import { resolve } from 'node:path';
import { launch, openBrowser, runningServer, worktree } from './launch.ts';
import type { Turn } from '../shared/types.ts';
import { listenForReviews, watchHost } from './remote.ts';

type Json = Record<string, unknown>;

const help = `Diff Tool agent hook

Usage:
  diff-tool [open] [all | branch | last | REF] [--no-open]
  diff-tool watch SSH_ALIAS
  diff-tool health
  diff-tool turn start [--session ID] [--label TEXT]
  diff-tool turn ready TURN_ID
  diff-tool answer QUESTION_ID [--text TEXT | --file PATH]
  diff-tool reply REQUEST_ID [--text TEXT | --file PATH]

For answer and reply, omit --text and --file to read UTF-8 text from stdin.
Set DIFF_TOOL_URL to the running service (default http://127.0.0.1:3000).
Set DIFF_TOOL_TOKEN if the service requires X-Diff-Tool-Token.
Set DIFF_TOOL_BROWSER_URL if the browser uses a different URL than the API.
Set DIFF_TOOL_NO_OPEN=1 to suppress automatic browser opening on turn ready.
Run the hook from the repository being reviewed.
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

function endpoint(): URL {
  let url: URL;
  try {
    url = new URL(process.env.DIFF_TOOL_URL || 'http://127.0.0.1:3000');
  } catch {
    throw new Error('DIFF_TOOL_URL must be a valid HTTP URL');
  }
  if (!['http:', 'https:'].includes(url.protocol)) throw new Error('DIFF_TOOL_URL must use HTTP or HTTPS');
  if (url.username || url.password || url.search || url.hash) {
    throw new Error('DIFF_TOOL_URL must not contain credentials, a query, or a fragment');
  }
  return url;
}

function browserReviewUrl(turnId: string): string {
  let url: URL;
  try {
    url = new URL(process.env.DIFF_TOOL_BROWSER_URL || endpoint().origin);
  } catch {
    throw new Error('DIFF_TOOL_BROWSER_URL must be a valid HTTP URL');
  }
  if (!['http:', 'https:'].includes(url.protocol)) throw new Error('DIFF_TOOL_BROWSER_URL must use HTTP or HTTPS');
  url.searchParams.set('source', 'turn');
  url.searchParams.set('turnId', turnId);
  return url.toString();
}

function announceReview(url: string, noOpen = false): void {
  const overSsh = Boolean(process.env.SSH_CONNECTION || process.env.SSH_CLIENT || process.env.SSH_TTY);
  process.stdout.write(`${url}\n`);
  if (overSsh) process.stderr.write(`Forward server port ${endpoint().port || '80'} over SSH to open this link locally.\n`);
  if (!noOpen) openBrowser(new URL(url));
}

async function api(path: string, method = 'GET', body?: Json): Promise<Json> {
  const url = new URL(path, endpoint());
  const response = await fetch(url, {
    method,
    headers: {
      ...(body ? { 'content-type': 'application/json' } : {}),
      ...(process.env.DIFF_TOOL_TOKEN ? { 'x-diff-tool-token': process.env.DIFF_TOOL_TOKEN } : {}),
    },
    body: body ? JSON.stringify(body) : undefined,
    signal: AbortSignal.timeout(path.startsWith('/api/turns/') ? 60_000 : 10_000),
  });
  const raw = await response.text();
  let data: Json;
  try {
    data = raw ? JSON.parse(raw) as Json : {};
  } catch {
    throw new Error(`Diff Tool returned a non-JSON response (${response.status})`);
  }
  if (!response.ok) {
    throw new Error(typeof data.error === 'string' ? data.error : `Diff Tool returned HTTP ${response.status}`);
  }
  return data;
}

async function checkRepo(localRoot = worktree().repo): Promise<void> {
  const { repo } = await api('/api/health');
  if (typeof repo !== 'string' || realpathSync(repo) !== localRoot) {
    throw new Error(`This Diff Tool service is reviewing ${repo || 'another repository'}, not ${localRoot}`);
  }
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

function field(data: Json, key: string): Json {
  const value = data[key];
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    throw new Error(`Diff Tool response has no ${key}`);
  }
  return value as Json;
}

async function openReview(args: string[]) {
  const modes = args.filter(arg => arg !== '--no-open');
  if (modes.length > 1 || modes[0]?.startsWith('-')) throw new Error(help);
  const mode = modes[0];
  const tree = worktree();
  if (process.env.DIFF_TOOL_URL) await checkRepo(tree.repo);
  else process.env.DIFF_TOOL_URL = await launch(tree);
  const url = new URL(process.env.DIFF_TOOL_BROWSER_URL || endpoint().origin);
  if (!['http:', 'https:'].includes(url.protocol)) throw new Error('Expected an HTTP browser URL');
  const terminal = process.env.HC_TERMINAL_ID;
  url.searchParams.set('session', terminal || 'local');
  url.searchParams.set('source', mode === 'branch' ? 'branch' : 'worktree');
  if (mode && !['all', 'last', 'branch'].includes(mode)) url.searchParams.set('base', mode);
  if (mode === 'last' || (!mode && terminal)) {
    const { turns } = await api('/api/turns');
    const turn = (turns as Turn[]).find(t => t.status === 'ready' && t.sessionId === (terminal || 'local'));
    if (turn) {
      url.searchParams.set('source', 'turn');
      url.searchParams.set('turnId', turn.id);
    } else if (mode === 'last') process.stderr.write('No captured turn. Showing the worktree.\n');
  }
  announceReview(url.toString(), args.includes('--no-open'));
}

async function main(args: string[]): Promise<void> {
  if (args[0] === '--help' || args[0] === 'help') {
    process.stdout.write(help);
    return;
  }
  const command = args[0];
  if (command === 'watch') return watchHost(args[1] || '', openBrowser);
  if (command === 'listen') return listenForReviews();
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
    await checkRepo();
    const result = await api('/api/turns/start', 'POST', {
      sessionId: options.get('--session') || process.env.HC_TERMINAL_ID,
      ...(options.has('--label') ? { label: options.get('--label') } : {}),
    });
    const turn = field(result, 'turn');
    if (typeof turn.id !== 'string') throw new Error('Diff Tool did not return a turn ID');
    process.stdout.write(`${turn.id}\n`);
    return;
  }
  if (command === 'turn' && args[1] === 'ready') {
    const { positional } = parseOptions(args.slice(2), new Set());
    if (positional.length !== 1) throw new Error('Usage: diff-tool turn ready TURN_ID');
    await checkRepo();
    const result = await api(`/api/turns/${encodeURIComponent(positional[0])}/ready`, 'POST', {});
    const turn = field(result, 'turn');
    process.stdout.write(`${turn.id || positional[0]} ready\n`);
    try {
      announceReview(browserReviewUrl(String(turn.id || positional[0])));
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      process.stderr.write(`Review link unavailable: ${message}\n`);
    }
    return;
  }
  if (command === 'answer' || command === 'reply') {
    const { positional, options } = parseOptions(args.slice(1), new Set(['--text', '--file']));
    if (positional.length !== 1) throw new Error(`Usage: diff-tool ${command} NOTE_ID [--text TEXT | --file PATH]`);
    const content = await inputText(options);
    await checkRepo();
    const path = command === 'answer' ? '/api/answers' : '/api/replies';
    const body = command === 'answer' ? { noteId: positional[0], answer: content } : { noteId: positional[0], reply: content };
    const result = await api(path, 'POST', body);
    const note = field(result, 'note');
    process.stdout.write(`${command} recorded for ${note.id || positional[0]}\n`);
    return;
  }
  throw new Error(`Unknown command.\n\n${help}`);
}

main(process.argv.slice(2)).catch(error => {
  const message = error instanceof Error ? error.message : String(error);
  if (/fetch failed|ECONNREFUSED|TimeoutError/.test(message) || (error instanceof Error && error.cause)) {
    process.stderr.write('Cannot reach Diff Tool. Start the service and check DIFF_TOOL_URL.\n');
  } else {
    process.stderr.write(`diff-tool: ${message}\n`);
  }
  process.exitCode = 1;
});
