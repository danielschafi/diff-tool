import { repoId, serviceProof } from '../shared/ssh-proof.js';
import Fastify, { type FastifyReply, type FastifyRequest } from 'fastify';
import { realpathSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { feedbackPayload, previewDelivery, StalePreviewError, type DeliveryExpectations } from './delivery.js';
import { findRepo, getDiff, listRefSuggestions, listWorktrees, reviewTree, repoInfo, retainTurnTree, snapshotWorktree } from './git.js';
import { closeHerdr, deliverNotes, herdrSessions, retryQueuedDispatches, terminalCwd } from './herdr.js';
import type { HerdrTerminal } from '../integrations/herdr/client.js';
import { openStore, type Store } from './store.js';
import { registerPi } from './pi.js';
import { installGeneration } from '../shared/install-generation.js';
import type { Anchor, DiffSource, Note } from '../shared/types.js';

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function parseNoteIds(ids: unknown): string[] | null {
  if (!Array.isArray(ids) || ids.length === 0 || ids.some(id => typeof id !== 'string') || new Set(ids).size !== ids.length) {
    return null;
  }
  return ids;
}

function parseExpectations(
  rawBody: unknown,
  singleNoteId?: string,
): { expectations?: DeliveryExpectations; error?: string } {
  const body = rawBody ?? {};
  if (!isPlainObject(body)) return { error: 'Invalid request body' };
  const { expectedSessionId, expectedPayload } = body;
  if (expectedSessionId !== undefined && expectedSessionId !== null && typeof expectedSessionId !== 'string') {
    return { error: 'expectedSessionId must be a string or null' };
  }
  if (expectedPayload !== undefined && typeof expectedPayload !== 'string') {
    return { error: 'expectedPayload must be a string' };
  }

  let expectedVersions: Record<string, string> | undefined;
  if (singleNoteId !== undefined) {
    if (body.expectedVersion !== undefined) {
      if (typeof body.expectedVersion !== 'string') return { error: 'expectedVersion must be a string' };
      expectedVersions = { [singleNoteId]: body.expectedVersion };
    }
  } else if (body.expectedVersions !== undefined) {
    if (!isPlainObject(body.expectedVersions) || Object.values(body.expectedVersions).some(v => typeof v !== 'string')) {
      return { error: 'expectedVersions must be a map of strings' };
    }
    expectedVersions = body.expectedVersions as Record<string, string>;
  }

  if (expectedVersions === undefined && expectedSessionId === undefined && expectedPayload === undefined) {
    return {};
  }
  return {
    expectations: {
      ...(expectedVersions !== undefined ? { expectedVersions } : {}),
      ...(expectedSessionId !== undefined ? { expectedSessionId: expectedSessionId as string | null } : {}),
      ...(expectedPayload !== undefined ? { expectedPayload } : {}),
    },
  };
}

export async function createApp(repo: string, store: Store, generation?: string) {
const remoteToken = process.env.DIFF_TOOL_REMOTE_TOKEN;
delete process.env.DIFF_TOOL_REMOTE_TOKEN;
const app = Fastify({ logger: process.env.DIFF_TOOL_LOG === '1', bodyLimit: 2 * 1024 * 1024 });

app.addHook('onRequest', async (request, reply) => {
  const challenge = request.headers['x-diff-tool-challenge'];
  if (remoteToken && request.method === 'HEAD' && request.url === '/api/health' &&
      typeof challenge === 'string' && /^[a-f0-9]{64}$/.test(challenge)) {
    if (generation) reply.header('x-diff-tool-generation', generation);
    return reply.code(204).header('x-diff-tool-proof', serviceProof(remoteToken, repoId(repo), challenge)).send();
  }
  if (remoteToken && request.headers['x-diff-tool-token'] !== remoteToken) {
    return reply.code(403).send({ error: 'Invalid remote review credential' });
  }
  if (request.method === 'GET' || request.method === 'HEAD' || request.method === 'OPTIONS') return;
  const token = remoteToken || process.env.DIFF_TOOL_TOKEN;
  if (token && request.headers['x-diff-tool-token'] !== token) {
    return reply.code(403).send({ error: 'Invalid Diff Tool token' });
  }
  const origin = request.headers.origin;
  const host = request.headers.host;
  if (origin && host && new URL(origin).host !== host) {
    return reply.code(403).send({ error: 'Cross-origin mutations are not allowed' });
  }
});

const pi = registerPi(app, repo, store);
app.get('/api/health', async () => ({ ok: true, repo, pid: process.pid, pi: 1, ...(generation && { installGeneration: generation }) }));

function herdrSessionName(session: HerdrTerminal): string {
  if (session.name?.trim()) return session.name.trim();
  const app = typeof session.status?.app === 'string' ? session.status.app.trim() : '';
  const rawTitle = (session.title || (typeof session.status?.title === 'string' ? session.status.title : '')).trim();
  const title = rawTitle.length > 36 ? `${rawTitle.slice(0, 35)}…` : rawTitle;
  const label = [app, title].filter(Boolean).join(' · ');
  return label ? `${label} (${session.address})` : session.address;
}

app.get('/api/bootstrap', async request => {
  const direct = pi.sessions(request);
  const herdr = direct.length ? { sessions: [], available: false } : await herdrSessions(repo);
  return {
    repo: await repoInfo(repo),
    turns: store.listTurns().filter(turn => pi.canAccess(request, turn)),
    sessions: [...direct, ...herdr.sessions.map(session => ({
      id: session.address,
      name: herdrSessionName(session),
      status: session.status?.state || session.state,
      cwd: terminalCwd(session) || session.cwd,
    }))],
    herdrAvailable: herdr.available,
  };
});

app.get('/api/sessions', async () => herdrSessions(repo));

app.get('/api/worktrees', async () => ({ worktrees: await listWorktrees(repo) }));

app.get('/api/refs', async (request, reply) => {
  const { q } = request.query as { q?: unknown };
  if (q !== undefined && (typeof q !== 'string' || q.length > 120)) {
    return reply.code(400).send({ error: 'Search must be at most 120 characters' });
  }
  return { refs: await listRefSuggestions(repo, q as string | undefined) };
});

app.get('/api/diff', async (request, reply) => {
  const q = request.query as Record<string, string | undefined>;
  const source = (q.source || 'worktree') as DiffSource;
  if (!['worktree', 'commit', 'branch', 'turn'].includes(source)) {
    return reply.code(400).send({ error: 'Unknown diff source' });
  }
  try {
    const turn = source === 'turn' && q.turnId ? store.getTurn(q.turnId) : null;
    if (turn && !pi.canAccess(request, turn)) return reply.code(404).send({ error: 'Turn not found' });
    const selected = await reviewTree(repo, q.worktree);
    if (source === 'turn' && selected !== repo) return reply.code(400).send({ error: 'Agent turns belong to the original worktree' });
    const comparison = {
      source, target: q.target, base: q.base, turnId: q.turnId,
      context: q.context === '20' ? 20 as const : 3 as const, previews: true,
      beforeTree: turn?.beforeTree, afterTree: turn?.afterTree ?? undefined,
    };
    if (source === 'worktree' && typeof q.knownRevision === 'string') {
      const diff = await getDiff(selected, comparison, q.knownRevision);
      return diff ?? reply.type('application/json').send('null');
    }
    return await getDiff(selected, comparison);
  } catch (error) {
    return reply.code(400).send({ error: error instanceof Error ? error.message : String(error) });
  }
});

app.get('/api/turns', async request => ({ turns: store.listTurns().filter(turn => pi.canAccess(request, turn)) }));

app.post('/api/turns/start', async (request, reply) => {
  const body = request.body as { sessionId?: string; label?: string } | null;
  if (body?.sessionId && (typeof body.sessionId !== 'string' || body.sessionId.startsWith('pi:'))) {
    return reply.code(400).send({ error: 'Use the Pi extension to capture a Pi task' });
  }
  const beforeTree = await snapshotWorktree(repo);
  const turn = store.startTurn(body?.sessionId || 'local', beforeTree, body?.label);
  await retainTurnTree(repo, turn.id, 'before', beforeTree);
  return reply.code(201).send({ turn });
});

app.post('/api/turns/:id/ready', async (request, reply) => {
  const { id } = request.params as { id: string };
  const existing = store.getTurn(id);
  if (!existing || existing.sessionId.startsWith('pi:')) return reply.code(404).send({ error: 'Turn not found' });
  const afterTree = await snapshotWorktree(repo);
  await retainTurnTree(repo, id, 'after', afterTree);
  const turn = store.readyTurn(id, afterTree);
  return { turn };
});

app.get('/api/notes', async (request) => {
  const { reviewId } = request.query as { reviewId?: string };
  return { notes: store.listNotes(reviewId).filter(note => pi.canAccess(request, note)) };
});

app.post('/api/notes', async (request, reply) => {
  const body = request.body as {
    reviewId?: string; mode?: Note['mode']; body?: string;
    anchor?: Anchor; sessionId?: string; send?: boolean;
  } | null;
  if (!body?.reviewId || !['change', 'ask'].includes(body.mode || '') || !body.body?.trim() || !body.anchor?.path) {
    return reply.code(400).send({ error: 'reviewId, mode, body and anchor.path are required' });
  }
  if (body.sessionId && (typeof body.sessionId !== 'string' || !pi.canAccess(request, { sessionId: body.sessionId }))) {
    return reply.code(403).send({ error: 'Open /diff-tool again in your Pi session' });
  }
  const note = store.createNote({
    reviewId: body.reviewId, mode: body.mode!, body: body.body.trim(),
    anchor: body.anchor, sessionId: body.sessionId,
  });
  return reply.code(201).send({ note, ...(body.send ? { payload: feedbackPayload([note]), delivered: false } : {}) });
});

app.patch('/api/notes/:id', async (request, reply) => {
  const { id } = request.params as { id: string };
  const body = request.body as { body?: string; mode?: Note['mode'] } | null;
  if (!body || (body.mode && !['change', 'ask'].includes(body.mode)) ||
      (body.body !== undefined && !body.body.trim())) {
    return reply.code(400).send({ error: 'Invalid note update' });
  }
  const existing = store.getNote(id);
  if (!existing || !pi.canAccess(request, existing) || existing.status !== 'draft') return reply.code(404).send({ error: 'Unsent draft not found' });
  const note = store.updateNote(id, {
    ...(body.body !== undefined ? { body: body.body.trim() } : {}),
    ...(body.mode !== undefined ? { mode: body.mode } : {}),
  });
  return note ? { note } : reply.code(404).send({ error: 'Note not found' });
});

app.delete('/api/notes/:id', async (request, reply) => {
  const { id } = request.params as { id: string };
  const note = store.getNote(id);
  return note && pi.canAccess(request, note) && store.deleteDraftNote(id) ? { deleted: true } : reply.code(404).send({ error: 'Unsent draft not found' });
});

function loadAccessibleNotes(request: FastifyRequest, ids: string[]): Note[] | null {
  const notes = ids.map(id => store.getNote(id));
  if (notes.some(note => !note || !pi.canAccess(request, note))) return null;
  return notes as Note[];
}

async function sendDelivering(
  notes: Note[],
  expectations: DeliveryExpectations | undefined,
  reply: FastifyReply,
): Promise<Awaited<ReturnType<typeof deliverNotes>> | null> {
  try {
    return await deliverNotes(notes, store, repo, expectations);
  } catch (error) {
    if (error instanceof StalePreviewError) {
      reply.code(409).send({ error: error.message, stale: true });
      return null;
    }
    throw error;
  }
}

app.post('/api/notes/preview', async (request, reply) => {
  const body = request.body ?? {};
  if (!isPlainObject(body)) return reply.code(400).send({ error: 'Invalid request body' });
  const ids = parseNoteIds(body.ids);
  if (!ids) return reply.code(400).send({ error: 'ids must be a nonempty array' });
  const notes = loadAccessibleNotes(request, ids);
  if (!notes) return reply.code(404).send({ error: 'One or more notes not found' });
  return previewDelivery(notes);
});

app.post('/api/notes/:id/send', async (request, reply) => {
  const { id } = request.params as { id: string };
  const note = store.getNote(id);
  if (!note || !pi.canAccess(request, note)) return reply.code(404).send({ error: 'Note not found' });
  const parsed = parseExpectations(request.body, note.id);
  if (parsed.error) return reply.code(400).send({ error: parsed.error });
  const result = await sendDelivering([note], parsed.expectations, reply);
  if (!result) return reply;
  return { note: result.notes[0], payload: result.payload, delivered: result.delivered, error: result.error };
});

app.post('/api/notes/:id/cancel', async (request, reply) => {
  const { id } = request.params as { id: string };
  const dispatch = store.findQueuedDispatchForNote(id);
  if (!dispatch || !pi.canAccess(request, dispatch)) return reply.code(404).send({ error: 'No queued send for this item' });
  store.finishDispatch(dispatch.id, 'cancelled');
  return { notes: dispatch.noteIds.map(noteId => store.getNote(noteId)) };
});

app.post('/api/notes/send-batch', async (request, reply) => {
  const body = request.body ?? {};
  if (!isPlainObject(body)) return reply.code(400).send({ error: 'Invalid request body' });
  const ids = parseNoteIds(body.ids);
  if (!ids) return reply.code(400).send({ error: 'ids must be a nonempty array' });
  const parsed = parseExpectations(body);
  if (parsed.error) return reply.code(400).send({ error: parsed.error });
  const notes = loadAccessibleNotes(request, ids);
  if (!notes) return reply.code(404).send({ error: 'One or more notes not found' });
  const result = await sendDelivering(notes, parsed.expectations, reply);
  return result ?? reply;
});

app.post('/api/answers', async (request, reply) => {
  const { noteId, answer } = (request.body || {}) as { noteId?: string; answer?: string };
  if (!noteId || !answer?.trim()) return reply.code(400).send({ error: 'noteId and answer required' });
  const note = store.getNote(noteId);
  if (!note || note.sessionId?.startsWith('pi:') || note.mode !== 'ask') return reply.code(404).send({ error: 'Question not found' });
  return { note: store.updateNote(noteId, { answer: answer.trim(), status: 'answered' }) };
});

app.post('/api/replies', async (request, reply) => {
  const { noteId, reply: text } = (request.body || {}) as { noteId?: string; reply?: string };
  if (!noteId || !text?.trim()) return reply.code(400).send({ error: 'noteId and reply required' });
  const note = store.getNote(noteId);
  if (!note || note.sessionId?.startsWith('pi:')) return reply.code(404).send({ error: 'Note not found' });
  return { note: store.updateNote(noteId, { reply: text.trim(), status: 'answered' }) };
});

return app;
}

const isEntry = !!process.argv[1] && realpathSync(fileURLToPath(import.meta.url)) === realpathSync(process.argv[1]);
if (isEntry) {
  const repo = await findRepo(process.env.DIFF_TOOL_REPO || process.cwd());
  const store = await openStore(repo);
  const generation = !import.meta.url.endsWith('.ts') && process.env.DIFF_TOOL_MANAGED === '1' && process.env.DIFF_TOOL_REMOTE_TOKEN
    ? process.env.DIFF_TOOL_INSTALL_GENERATION : undefined;
  const installMarker = new URL('../../.authenticated', import.meta.url);
  const app = await createApp(repo, store, generation);
  const port = Number(process.env.PORT || 3000);
  const host = process.env.HOST || '127.0.0.1';
  let lastActivity = Date.now();
  const managed = process.env.DIFF_TOOL_MANAGED === '1';
  if (managed) app.addHook('onRequest', async () => { lastActivity = Date.now(); });
  const address = await app.listen({ port, host });
  if (managed) process.send?.(Number(new URL(address).port));

  let retryInProgress = false;
  const retryTimer = setInterval(async () => {
    if (retryInProgress) return;
    const installed = generation && installGeneration(installMarker);
    if (installed && installed !== generation) {
      await shutdown();
      return;
    }
    if (managed && Date.now() - lastActivity > 30 * 60_000 && !store.listQueuedDispatches().length) {
      await shutdown();
      return;
    }
    retryInProgress = true;
    try { await retryQueuedDispatches(store, repo); }
    catch (error) { app.log.error(error); }
    finally { retryInProgress = false; }
  }, 3000);
  retryTimer.unref();

  async function shutdown() {
    clearInterval(retryTimer);
    await app.close();
    closeHerdr();
    store.close();
    process.exit(0);
  }
  for (const signal of ['SIGINT', 'SIGTERM'] as const) process.once(signal, shutdown);
}
