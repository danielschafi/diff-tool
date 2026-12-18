import Fastify from 'fastify';
import fastifyStatic from '@fastify/static';
import { existsSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { feedbackPayload } from './delivery.js';
import { findRepo, getDiff, listRefSuggestions, repoInfo, retainTurnTree, snapshotWorktree } from './git.js';
import { closeHerdr, deliverNotes, herdrSessions, retryQueuedDispatches } from './herdr.js';
import { openStore } from './store.js';
import type { Anchor, DiffSource, Note } from '../shared/types.js';

const repo = await findRepo(process.env.DIFF_TOOL_REPO || process.cwd());
const store = await openStore(repo);
const app = Fastify({ logger: process.env.DIFF_TOOL_LOG === '1', bodyLimit: 2 * 1024 * 1024 });

app.addHook('onRequest', async (request, reply) => {
  if (request.method === 'GET' || request.method === 'HEAD' || request.method === 'OPTIONS') return;
  const token = process.env.DIFF_TOOL_TOKEN;
  if (token && request.headers['x-diff-tool-token'] !== token) {
    return reply.code(403).send({ error: 'Invalid Diff Tool token' });
  }
  const origin = request.headers.origin;
  const host = request.headers.host;
  if (origin && host && new URL(origin).host !== host) {
    return reply.code(403).send({ error: 'Cross-origin mutations are not allowed' });
  }
});

app.get('/api/health', async () => ({ ok: true, repo }));

app.get('/api/bootstrap', async () => {
  const herdr = await herdrSessions(repo);
  return {
    repo: await repoInfo(repo),
    turns: store.listTurns(),
    sessions: herdr.sessions.map(session => ({
      id: session.address,
      name: session.name || session.title || session.address,
      status: session.status?.state || session.state,
      cwd: session.cwd,
    })),
    herdrAvailable: herdr.available,
  };
});

app.get('/api/sessions', async () => herdrSessions(repo));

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
    return await getDiff(repo, {
      source, target: q.target, base: q.base, turnId: q.turnId,
      beforeTree: turn?.beforeTree, afterTree: turn?.afterTree ?? undefined,
    });
  } catch (error) {
    return reply.code(400).send({ error: error instanceof Error ? error.message : String(error) });
  }
});

app.get('/api/turns', async () => ({ turns: store.listTurns() }));

app.post('/api/turns/start', async (request, reply) => {
  const body = request.body as { sessionId?: string; label?: string } | null;
  const beforeTree = await snapshotWorktree(repo);
  const turn = store.startTurn(body?.sessionId || 'local', beforeTree, body?.label);
  await retainTurnTree(repo, turn.id, 'before', beforeTree);
  return reply.code(201).send({ turn });
});

app.post('/api/turns/:id/ready', async (request, reply) => {
  const { id } = request.params as { id: string };
  if (!store.getTurn(id)) return reply.code(404).send({ error: 'Turn not found' });
  const afterTree = await snapshotWorktree(repo);
  await retainTurnTree(repo, id, 'after', afterTree);
  const turn = store.readyTurn(id, afterTree);
  return { turn };
});

app.get('/api/notes', async (request) => {
  const { reviewId } = request.query as { reviewId?: string };
  return { notes: store.listNotes(reviewId) };
});

app.post('/api/notes', async (request, reply) => {
  const body = request.body as {
    reviewId?: string; mode?: Note['mode']; body?: string;
    anchor?: Anchor; sessionId?: string; send?: boolean;
  } | null;
  if (!body?.reviewId || !['change', 'ask'].includes(body.mode || '') || !body.body?.trim() || !body.anchor?.path) {
    return reply.code(400).send({ error: 'reviewId, mode, body and anchor.path are required' });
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
  if (!existing || existing.status !== 'draft') return reply.code(404).send({ error: 'Unsent draft not found' });
  const note = store.updateNote(id, { body: body.body?.trim(), mode: body.mode });
  return note ? { note } : reply.code(404).send({ error: 'Note not found' });
});

app.delete('/api/notes/:id', async (request, reply) => {
  const { id } = request.params as { id: string };
  return store.deleteDraftNote(id) ? { deleted: true } : reply.code(404).send({ error: 'Unsent draft not found' });
});

app.post('/api/notes/:id/send', async (request, reply) => {
  const { id } = request.params as { id: string };
  const note = store.getNote(id);
  if (!note) return reply.code(404).send({ error: 'Note not found' });
  const result = await deliverNotes([note], store, repo);
  return { note: result.notes[0], payload: result.payload, delivered: result.delivered, error: result.error };
});

app.post('/api/notes/:id/cancel', async (request, reply) => {
  const { id } = request.params as { id: string };
  const dispatch = store.findQueuedDispatchForNote(id);
  if (!dispatch) return reply.code(404).send({ error: 'No queued send for this item' });
  store.finishDispatch(dispatch.id, 'cancelled');
  return { notes: dispatch.noteIds.map(noteId => store.getNote(noteId)) };
});

app.post('/api/notes/send-batch', async (request, reply) => {
  const { ids } = (request.body || {}) as { ids?: string[] };
  if (!Array.isArray(ids) || ids.length === 0 || ids.some(id => typeof id !== 'string') || new Set(ids).size !== ids.length) {
    return reply.code(400).send({ error: 'ids must be a nonempty array' });
  }
  const notes = ids.map(id => store.getNote(id));
  if (notes.some(note => !note)) return reply.code(404).send({ error: 'One or more notes not found' });
  return deliverNotes(notes as Note[], store, repo);
});

app.post('/api/answers', async (request, reply) => {
  const { noteId, answer } = (request.body || {}) as { noteId?: string; answer?: string };
  if (!noteId || !answer?.trim()) return reply.code(400).send({ error: 'noteId and answer required' });
  const note = store.getNote(noteId);
  if (!note || note.mode !== 'ask') return reply.code(404).send({ error: 'Question not found' });
  return { note: store.updateNote(noteId, { answer: answer.trim(), status: 'answered' }) };
});

app.post('/api/replies', async (request, reply) => {
  const { noteId, reply: text } = (request.body || {}) as { noteId?: string; reply?: string };
  if (!noteId || !text?.trim()) return reply.code(400).send({ error: 'noteId and reply required' });
  const note = store.getNote(noteId);
  if (!note) return reply.code(404).send({ error: 'Note not found' });
  return { note: store.updateNote(noteId, { reply: text.trim(), status: 'answered' }) };
});

const appRoot = join(dirname(fileURLToPath(import.meta.url)), '..');
const builtClient = process.env.DIFF_TOOL_CLIENT_DIST || join(appRoot, 'client', 'dist');
if (existsSync(builtClient)) {
  await app.register(fastifyStatic, { root: builtClient, prefix: '/' });
  app.setNotFoundHandler((request, reply) => {
    if (request.url.startsWith('/api/')) return reply.code(404).send({ error: 'Not found' });
    return reply.sendFile('index.html');
  });
}

const port = Number(process.env.PORT || 3000);
const host = process.env.HOST || '127.0.0.1';
await app.listen({ port, host });

let retryInProgress = false;
const retryTimer = setInterval(async () => {
  if (retryInProgress) return;
  retryInProgress = true;
  try { await retryQueuedDispatches(store, repo); }
  catch (error) { app.log.error(error); }
  finally { retryInProgress = false; }
}, 3000);
retryTimer.unref();

for (const signal of ['SIGINT', 'SIGTERM'] as const) {
  process.on(signal, async () => { clearInterval(retryTimer); await app.close(); closeHerdr(); store.close(); process.exit(0); });
}
