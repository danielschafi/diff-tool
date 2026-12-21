import { realpathSync } from 'node:fs';
import { launch, openBrowser, remoteHeaders, worktree } from './launch.ts';
import type { Turn } from '../shared/types.ts';

export type Json = Record<string, unknown>;

export function endpoint(): URL {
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

export function browserReviewUrl(turnId: string): string {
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

/** Hand the review link to the user without claiming the CLI's stdout. */
export function shareReview(url: string, noOpen = false): void {
  const overSsh = Boolean(process.env.SSH_CONNECTION || process.env.SSH_CLIENT || process.env.SSH_TTY);
  if (overSsh && noOpen && !process.env.DIFF_TOOL_SSH_DIRECT) process.stderr.write(`Forward server port ${endpoint().port || '80'} over SSH to open this link locally.\n`);
  if (!noOpen) openBrowser(new URL(url));
}

export async function api(path: string, method = 'GET', body?: Json): Promise<Json> {
  const url = new URL(path, endpoint());
  const response = await fetch(url, {
    method, redirect: 'error',
    headers: {
      ...(body ? { 'content-type': 'application/json' } : {}),
      ...(process.env.DIFF_TOOL_TOKEN ? { 'x-diff-tool-token': process.env.DIFF_TOOL_TOKEN } : {}),
      ...remoteHeaders(url.origin),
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

export async function checkRepo(localRoot = worktree().repo): Promise<void> {
  const { repo } = await api('/api/health');
  if (typeof repo !== 'string' || realpathSync(repo) !== localRoot) {
    throw new Error(`This Diff Tool service is reviewing ${repo || 'another repository'}, not ${localRoot}`);
  }
}

export function field(data: Json, key: string): Json {
  const value = data[key];
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    throw new Error(`Diff Tool response has no ${key}`);
  }
  return value as Json;
}

/** Validate the configured service, or discover and start one for this worktree. */
export async function connectServer(): Promise<void> {
  if (process.env.DIFF_TOOL_URL) {
    await checkRepo();
    return;
  }
  process.env.DIFF_TOOL_URL = await launch(worktree());
}

export function friendlyError(error: unknown): string {
  const message = error instanceof Error ? error.message : String(error);
  if (/fetch failed|ECONNREFUSED|TimeoutError/.test(message) || (error instanceof Error && error.cause)) {
    return 'Cannot reach Diff Tool. Start the service and check DIFF_TOOL_URL.';
  }
  return message;
}

export async function startTurn(options: { session?: string; label?: string } = {}): Promise<string> {
  await checkRepo();
  const result = await api('/api/turns/start', 'POST', {
    sessionId: options.session || process.env.HC_TERMINAL_ID,
    ...(options.label ? { label: options.label } : {}),
  });
  const turn = field(result, 'turn');
  if (typeof turn.id !== 'string' || !turn.id) throw new Error('Diff Tool did not return a turn ID');
  return turn.id;
}

export async function readyTurn(turnId: string): Promise<{ id: string; url: string }> {
  await checkRepo();
  const result = await api(`/api/turns/${encodeURIComponent(turnId)}/ready`, 'POST', {});
  const turn = field(result, 'turn');
  const id = typeof turn.id === 'string' && turn.id ? turn.id : turnId;
  return { id, url: browserReviewUrl(id) };
}

export async function respondNote(kind: 'answer' | 'reply', noteId: string, text: string): Promise<string> {
  if (Buffer.byteLength(text, 'utf8') > 1_000_000) throw new Error('Answer or reply is too large (maximum 1 MB)');
  await checkRepo();
  const path = kind === 'answer' ? '/api/answers' : '/api/replies';
  const body = kind === 'answer' ? { noteId, answer: text } : { noteId, reply: text };
  const result = await api(path, 'POST', body);
  const note = field(result, 'note');
  return typeof note.id === 'string' && note.id ? note.id : noteId;
}

/** Resolve the review link for a worktree, branch, latest captured turn, or base ref. */
export async function openReviewUrl(mode?: string): Promise<{ url: string; usedTurn: boolean }> {
  await connectServer();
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
      return { url: url.toString(), usedTurn: true };
    }
  }
  return { url: url.toString(), usedTurn: false };
}
