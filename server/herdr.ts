import { realpathSync } from 'node:fs';
import { isAbsolute, relative, sep } from 'node:path';
import { HerdrClient, HerdrRpcError, type HerdrTerminal } from '../integrations/herdr/client.js';
import type { Note } from '../shared/types.js';
import { assertDeliveryFresh, feedbackPayload, StalePreviewError, type DeliveryExpectations } from './delivery.js';
import type { Dispatch, Store } from './store.js';

const client = new HerdrClient({ command: process.env.DIFF_TOOL_HC_COMMAND || 'hc' });

function canonicalPath(path: string): string {
  try {
    return realpathSync(path);
  } catch {
    return path;
  }
}

export function terminalCwd(terminal: HerdrTerminal): string | undefined {
  return terminal.foreground?.cwd || terminal.cwd || undefined;
}

function inRepo(cwd: string, repo: string): boolean {
  const path = relative(canonicalPath(repo), canonicalPath(cwd));
  return !isAbsolute(path) && path !== '..' && !path.startsWith(`..${sep}`);
}

export async function herdrSessions(repo: string): Promise<{ sessions: HerdrTerminal[]; available: boolean; error?: string }> {
  try {
    const terminals = await client.listTerminals();
    return {
      sessions: terminals.filter(t => {
        const cwd = terminalCwd(t);
        return Boolean(t.status?.state && cwd && inRepo(cwd, repo));
      }),
      available: true,
    };
  } catch (error) {
    return { sessions: [], available: false, error: error instanceof Error ? error.message : String(error) };
  }
}

export async function deliverNotes(
  notes: Note[],
  store: Store,
  repo: string,
  expectations?: DeliveryExpectations,
): Promise<{
  notes: Note[]; payload: string; delivered: boolean; error?: string;
}> {
  assertDeliveryFresh(notes, expectations);
  const payload = feedbackPayload(notes);
  const sessionId = notes[0]?.sessionId;
  if (!sessionId || notes.some(n => n.sessionId !== sessionId)) {
    return { notes, payload, delivered: false, error: 'Choose one agent session to send to' };
  }
  if (notes.some(note => store.getNote(note.id)?.status !== 'draft')) {
    return { notes: notes.map(note => store.getNote(note.id) || note), payload, delivered: false,
      error: 'One or more items were already sent or queued' };
  }
  try {
    if (sessionId.startsWith('pi:')) {
      store.enqueueDispatch(notes, sessionId, payload, expectations);
      return { notes: notes.map(note => store.getNote(note.id) || note), payload, delivered: false };
    }
    const available = await herdrSessions(repo);
    const session = available.sessions.find(s => s.address === sessionId);
    if (!session) {
      return { notes, payload, delivered: false, error: 'Selected agent session is not in this worktree' };
    }
    const dispatch = store.enqueueDispatch(notes, sessionId, payload, expectations);
    const result = await sendDispatch(dispatch, store, repo, session);
    return { notes: dispatch.noteIds.map(id => store.getNote(id)!), payload,
      delivered: result === 'sent', ...(result === 'failed' ? { error: store.getDispatch(dispatch.id)?.error || 'Send failed' } : {}) };
  } catch (error) {
    if (error instanceof StalePreviewError) throw error;
    return { notes, payload, delivered: false, error: error instanceof Error ? error.message : String(error) };
  }
}

function isBusy(session: HerdrTerminal): boolean {
  return Boolean(session.status?.state && session.status.state !== 'idle' && session.status.state !== 'done');
}

async function sendDispatch(dispatch: Dispatch, store: Store, repo: string, knownSession?: HerdrTerminal): Promise<'queued' | 'sent' | 'failed'> {
  const session = knownSession || (await herdrSessions(repo)).sessions.find(s => s.address === dispatch.sessionId);
  if (!session || isBusy(session)) return 'queued';
  if (!store.claimDispatch(dispatch.id)) return 'queued';
  try {
    await client.sendWhenReady(dispatch.sessionId, dispatch.payload, session.status?.state || 'idle');
    store.finishDispatch(dispatch.id, 'sent');
    return 'sent';
  } catch (error) {
    const kind = error instanceof HerdrRpcError ? error.rpc.data?.kind : undefined;
    if (kind === 'status_mismatch' || kind === 'precondition') {
      store.finishDispatch(dispatch.id, 'queued');
      return 'queued';
    }
    store.finishDispatch(dispatch.id, 'failed', error instanceof Error ? error.message : String(error));
    return 'failed';
  }
}

/** Retry only items the user explicitly sent, preserving their pinned session and batch grouping. */
export async function retryQueuedDispatches(store: Store, repo: string): Promise<void> {
  const queued = store.listQueuedDispatches().filter(item => !item.sessionId.startsWith('pi:'));
  if (!queued.length) return;
  const available = await herdrSessions(repo);
  if (!available.available) return;
  for (const dispatch of queued) {
    if (dispatch.noteIds.some(id => store.getNote(id)?.status !== 'queued')) {
      store.finishDispatch(dispatch.id, 'cancelled');
      continue;
    }
    const session = available.sessions.find(s => s.address === dispatch.sessionId);
    if (session) await sendDispatch(dispatch, store, repo, session);
  }
}

export function closeHerdr(): void { client.close(); }
