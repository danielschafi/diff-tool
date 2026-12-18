import { createHash } from 'node:crypto';
import type { FastifyInstance, FastifyRequest } from 'fastify';
import { retainTurnTree } from './git.js';
import type { Store } from './store.js';
import type { Note } from '../shared/types.js';

interface Connection {
  secret: string;
  browser: string;
  pending?: string;
  seen: number;
}

// Browser links can submit reviews, but cannot consume them or impersonate Pi.
export function registerPi(app: FastifyInstance, repo: string, store: Store) {
  const connections = new Map<string, Connection>();
  // A browser authorization belongs to one server lifetime. Never replay an old send on reconnect.
  for (const item of store.listQueuedDispatches()) {
    if (item.sessionId.startsWith('pi:')) store.finishDispatch(item.id, 'cancelled');
  }

  function disconnect(id: string, client: Connection) {
    connections.delete(id);
    if (client.pending) store.finishDispatch(client.pending, 'failed', 'Pi disconnected before confirming delivery');
    for (const item of store.listQueuedDispatches()) {
      if (item.sessionId === id) store.finishDispatch(item.id, 'cancelled');
    }
  }
  function expire() {
    for (const [id, client] of connections) {
      if (Date.now() - client.seen > 90_000) disconnect(id, client);
    }
  }
  const timer = setInterval(expire, 15_000);
  timer.unref();
  app.addHook('onClose', async () => { clearInterval(timer); });

  type Command = {
    session: string; id?: string; success?: boolean; text?: string;
    before?: string; after?: string; label?: string;
  };
  app.post<{ Params: { action: string }; Body: Command }>('/api/pi/:action', async (request, reply) => {
    const { action } = request.params;
    const { session, id, success, text, before, after, label } = request.body || {};
    const secret = request.headers['x-diff-tool-agent'];
    if (request.headers.origin || typeof secret !== 'string' || !/^[a-f0-9]{64}$/.test(secret) ||
        typeof session !== 'string' || !/^pi:[a-f0-9]{32}$/.test(session)) {
      return reply.code(403).send({ error: 'Invalid Pi connection' });
    }
    let client = connections.get(session);
    if (action === 'connect' && !client) {
      client = { secret, browser: createHash('sha256').update(secret).digest('hex'), seen: Date.now() };
      connections.set(session, client);
    }
    if (!client || client.secret !== secret) return reply.code(409).send({ error: 'Reopen /diff-tool from the active Pi session' });
    client.seen = Date.now();
    switch (action) {
      case 'ping': return { ok: true };
      case 'connect':
        return { browser: client.browser, latest: store.listTurns().find(t => t.sessionId === session && t.status === 'ready')?.id };
      case 'capture': {
        if (!before || !after || ![before, after].every(hash => /^[a-f0-9]{40,64}$/.test(hash))) {
          return reply.code(400).send({ error: 'Invalid snapshot' });
        }
        const turn = store.startTurn(session, before, label);
        await retainTurnTree(repo, turn.id, 'before', before);
        await retainTurnTree(repo, turn.id, 'after', after);
        store.readyTurn(turn.id, after);
        return { id: turn.id };
      }
      case 'poll': {
        if (client.pending) return { review: null };
        const item = store.listQueuedDispatches().find(d => d.sessionId === session);
        if (!item || !store.claimDispatch(item.id)) return { review: null };
        client.pending = item.id;
        return { review: { id: item.id, payload: item.payload } };
      }
      case 'ack': {
        if (!id || client.pending !== id || typeof success !== 'boolean') {
          return reply.code(409).send({ error: 'Unknown delivery' });
        }
        store.finishDispatch(id, success ? 'sent' : 'failed', success ? undefined : 'Pi rejected the review');
        delete client.pending;
        return { ok: true };
      }
      case 'respond': {
        const note = id && store.getNote(id);
        if (!note || note.sessionId !== session || note.status !== 'sent' || typeof text !== 'string' || !text.trim()) {
          return reply.code(400).send({ error: 'Expected a sent note in this Pi session and a nonempty response' });
        }
        const field = note.mode === 'ask' ? 'answer' : 'reply';
        store.updateNote(note.id, { [field]: text.trim(), status: 'answered' });
        return { ok: true };
      }
      case 'close':
        disconnect(session, client);
        return { ok: true };
      default: return reply.code(404).send({ error: 'Unknown Pi action' });
    }
  });

  function authorized(request: FastifyRequest, id: string) {
    const client = connections.get(id);
    return !!client && request.headers['x-diff-tool-review'] === client.browser;
  }
  return {
    sessions(request: FastifyRequest) {
      return [...connections.keys()].filter(id => authorized(request, id)).map(id => ({
        id, name: `Pi · ${id.slice(3, 11)}`, status: 'connected', cwd: repo,
      }));
    },
    canAccess(request: FastifyRequest, note: Pick<Note, 'sessionId'>) {
      return !note.sessionId?.startsWith('pi:') || authorized(request, note.sessionId);
    },
  };
}
