import { createHash, randomBytes } from 'node:crypto';
import { realpathSync } from 'node:fs';
import { snapshotWorktree } from '../server/git.ts';
import { launch, openBrowser, remoteHeaders, worktree } from './launch.ts';

interface Capture { before: string; after: string; label: string }
interface Review { id: string; payload: string }

/** Snapshot locally. Only an explicit /diff-tool opens a server and authorizes feedback. */
export function connectPi(cwd: string, sessionId: string) {
  const tree = worktree(cwd);
  const session = `pi:${createHash('sha256').update(sessionId).digest('hex').slice(0, 32)}`;
  const secret = randomBytes(32).toString('hex');
  let origin = '';
  let heartbeat: ReturnType<typeof setInterval> | undefined;
  let started: Pick<Capture, 'before' | 'label'> | undefined;
  let capture: Capture | undefined;
  let latest: string | undefined;
  let closed = false;

  async function request<T>(action: string, data: Partial<Capture> & { id?: string; success?: boolean; text?: string } = {}): Promise<T> {
    if (!origin || (closed && action !== 'close')) throw new Error('Open /diff-tool first');
    const headers: Record<string, string> = { 'content-type': 'application/json', 'x-diff-tool-agent': secret };
    if (process.env.DIFF_TOOL_TOKEN) headers['x-diff-tool-token'] = process.env.DIFF_TOOL_TOKEN;
    const res = await fetch(`${origin}/api/pi/${action}`, {
      method: 'POST', headers: { ...headers, ...remoteHeaders(origin) }, body: JSON.stringify({ session, ...data }), redirect: 'error',
      signal: AbortSignal.timeout(action === 'capture' ? 30_000 : 5000),
    });
    if (!res.ok) {
      const result = await res.json() as { error?: string };
      throw new Error(result.error || `Diff Tool returned HTTP ${res.status}`);
    }
    return await res.json() as T;
  }

  async function saveCapture() {
    const pending = capture;
    if (!pending || !origin || closed) return;
    const result = await request<{ id: string }>('capture', pending);
    latest = result.id;
    if (capture === pending) capture = undefined;
  }

  return {
    async start(label: string) {
      started = undefined;
      started = { before: await snapshotWorktree(tree.repo), label };
    },
    async ready() {
      const task = started;
      started = undefined;
      if (!task || closed) return;
      const after = await snapshotWorktree(tree.repo);
      if (task.before === after) return;
      capture = { ...task, after };
      await saveCapture();
    },
    async open(mode?: string) {
      if (closed) throw new Error('This Pi session has closed');
      const server = new URL(process.env.DIFF_TOOL_URL || await launch(tree));
      if (server.protocol !== 'http:' || !['127.0.0.1', 'localhost', '[::1]'].includes(server.hostname)) {
        throw new Error('Pi feedback requires a local Diff Tool server');
      }
      const health = await fetch(`${server.origin}/api/health`, { headers: remoteHeaders(server.origin), redirect: 'error', signal: AbortSignal.timeout(5000) });
      const info = await health.json() as { pi?: number; repo?: string };
      if (!info.repo || realpathSync(info.repo) !== tree.repo) throw new Error('Diff Tool is reviewing another worktree');
      if (info.pi !== 1) throw new Error('Restart the older Diff Tool server to enable Pi feedback');
      origin = server.origin;
      const connection = await request<{ browser: string; latest?: string }>('connect');
      latest = connection.latest;
      await saveCapture();
      if (closed) throw new Error('This Pi session has closed');
      clearInterval(heartbeat);
      heartbeat = setInterval(() => { void request('ping').catch(() => {}); }, 30_000);
      heartbeat.unref();
      const url = new URL(process.env.DIFF_TOOL_BROWSER_URL || origin);
      if (!['http:', 'https:'].includes(url.protocol)) throw new Error('Expected an HTTP browser URL');
      url.searchParams.set('session', session);
      const turn = (!mode || mode === 'last') && latest;
      if (turn) {
        url.searchParams.set('source', 'turn');
        url.searchParams.set('turnId', turn);
      } else {
        url.searchParams.set('source', mode === 'branch' ? 'branch' : 'worktree');
        if (mode && !['all', 'last', 'branch'].includes(mode)) url.searchParams.set('base', mode);
      }
      url.hash = new URLSearchParams({ review: connection.browser }).toString();
      openBrowser(url);
      return url.href;
    },
    async poll() {
      const result = await request<{ review: Review | null }>('poll');
      return result.review;
    },
    async ack(id: string, success: boolean) { await request('ack', { id, success }); },
    async respond(id: string, text: string) { await request('respond', { id, text }); },
    async close() {
      if (closed) return;
      closed = true;
      clearInterval(heartbeat);
      if (origin) await request('close');
    },
  };
}
