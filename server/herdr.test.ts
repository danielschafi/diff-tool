import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { openStore, type Store } from './store.js';
import type { Note } from '../shared/types.js';

const originalCwd = process.cwd();
const fixtureDir = await mkdtemp(join(tmpdir(), 'diff-tool herdr test-'));
const repo = join(fixtureDir, 'repo');
const fakeHc = join(fixtureDir, 'connect.js');
const stateFile = join(fixtureDir, 'state.json');
const sendsFile = join(fixtureDir, 'sends.jsonl');
execFileSync('git', ['init', '-q', '-b', 'main', repo]);

await writeFile(join(fixtureDir, 'package.json'), '{"type":"module"}\n');
await writeFile(fakeHc, `import { appendFileSync, readFileSync } from 'node:fs';
import { createInterface } from 'node:readline';

const stateFile = process.env.MOCK_HC_STATE_FILE;
const sendsFile = process.env.MOCK_HC_SENDS_FILE;

function readState() {
  try { return JSON.parse(readFileSync(stateFile, 'utf8')); }
  catch { return { terminals: [] }; }
}
function expose(terminal) {
  const listState = terminal.listStatus || (terminal.status && terminal.status.state);
  return {
    address: terminal.address,
    name: terminal.name || terminal.address,
    title: terminal.title || terminal.address,
    cwd: terminal.cwd,
    foreground: terminal.foreground || null,
    state: terminal.state || 'live',
    status: listState ? { state: listState } : null,
    labels: terminal.labels || {},
    turn: terminal.turn || 3,
  };
}
function reply(id, result) {
  process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, result }) + '\\n');
}
function fail(id, kind, message, hint) {
  process.stdout.write(JSON.stringify({
    jsonrpc: '2.0', id,
    error: { code: -32000, message, data: hint ? { kind, hint } : { kind } },
  }) + '\\n');
}

const lines = createInterface({ input: process.stdin });
lines.on('line', (line) => {
  const request = JSON.parse(line);
  const state = readState();
  if (request.method === 'terminal.list') {
    const result = {
      terminals: state.terminals.filter((terminal) => terminal.listed !== false).map(expose),
      hidden_finished: 0,
      machines: [],
    };
    const delay = state.listDelayMs || 0;
    if (delay) setTimeout(() => reply(request.id, result), delay);
    else reply(request.id, result);
    return;
  }
  if (request.method === 'terminal.get') {
    const terminal = state.terminals.find((item) => item.address === request.params?.terminal && item.listed !== false);
    if (!terminal) fail(request.id, 'not_found', 'terminal not found');
    else reply(request.id, expose(terminal));
    return;
  }
  if (request.method === 'terminal.send') {
    const params = request.params || {};
    if (params.wait !== false) {
      fail(request.id, 'precondition', 'send requires wait false');
      return;
    }
    const terminal = state.terminals.find((item) => item.address === params.terminal && item.listed !== false);
    if (!terminal) {
      fail(request.id, 'not_found', 'terminal not found');
      return;
    }
    if (terminal.sendError) {
      fail(request.id, terminal.sendError.kind || 'internal', terminal.sendError.message || 'send failed', terminal.sendError.hint);
      return;
    }
    const sendState = terminal.sendStatus || (terminal.status && terminal.status.state) || 'idle';
    if (params.if && sendState !== params.if) {
      fail(request.id, 'status_mismatch', \`terminal is \${sendState}, not \${params.if}\`, 'Try when idle');
      return;
    }
    if (!params.if && sendState === 'blocked') {
      fail(request.id, 'blocked', 'terminal is blocked');
      return;
    }
    appendFileSync(sendsFile, JSON.stringify({ terminal: params.terminal, text: params.text, if: params.if ?? null }) + '\\n');
    const result = { turn: (terminal.turn || 3) + 1, status: sendState, started: true, wait: null };
    const delay = state.sendDelayMs || 0;
    if (delay) setTimeout(() => reply(request.id, result), delay);
    else reply(request.id, result);
    return;
  }
  fail(request.id, 'not_found', 'unknown method');
});
`);

process.chdir(fixtureDir);
process.env.DIFF_TOOL_HC_COMMAND = process.execPath;
process.env.MOCK_HC_STATE_FILE = stateFile;
process.env.MOCK_HC_SENDS_FILE = sendsFile;

const { deliverNotes, herdrSessions, retryQueuedDispatches, closeHerdr } = await import('./herdr.js');

after(async () => {
  closeHerdr();
  process.chdir(originalCwd);
  await rm(fixtureDir, { recursive: true, force: true, maxRetries: 10 });
});

type TerminalState = {
  address: string;
  cwd: string;
  foreground?: { cwd?: string; name?: string };
  status?: { state: string };
  listStatus?: string;
  sendStatus?: string;
  listed?: boolean;
  sendError?: { kind?: string; message?: string; hint?: string };
  turn?: number;
};

type FakeState = {
  terminals: TerminalState[];
  listDelayMs?: number;
  sendDelayMs?: number;
};

type SendRecord = { terminal: string; text: string; if?: string | null };

function terminal(address: string, status = 'idle', overrides: Partial<TerminalState> = {}): TerminalState {
  return { address, cwd: repo, status: { state: status }, turn: 3, ...overrides };
}

async function writeState(state: FakeState): Promise<void> {
  await writeFile(stateFile, JSON.stringify(state));
}

async function readSends(): Promise<Array<{ terminal: string; text: string }>> {
  try {
    const raw = await readFile(sendsFile, 'utf8');
    return raw.trim().split('\n').filter(Boolean).map(line => {
      const parsed = JSON.parse(line) as SendRecord;
      return { terminal: parsed.terminal, text: parsed.text };
    });
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return [];
    throw error;
  }
}

async function readRawSends(): Promise<SendRecord[]> {
  try {
    const raw = await readFile(sendsFile, 'utf8');
    return raw.trim().split('\n').filter(Boolean).map(line => JSON.parse(line) as SendRecord);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return [];
    throw error;
  }
}

async function freshStore(state: FakeState): Promise<Store> {
  const store = await openStore(repo);
  store.db.exec('DELETE FROM dispatches; DELETE FROM notes;');
  await writeState(state);
  await rm(sendsFile, { force: true });
  return store;
}

function createNote(store: Store, sessionId = 't1', body = 'Please fix this'): Note {
  return store.createNote({
    reviewId: 'review-1',
    mode: 'change',
    body,
    anchor: { path: 'src/a.ts', newLine: 4 },
    sessionId,
  });
}

function dispatchRows(store: Store): Array<{ id: string; status: string; session_id: string }> {
  return store.db.prepare('SELECT id, status, session_id FROM dispatches ORDER BY created_at, id').all() as Array<{
    id: string; status: string; session_id: string;
  }>;
}

test('pins delivery to the selected terminal and never sends to another idle terminal', async () => {
  const store = await freshStore({ terminals: [terminal('t1'), terminal('t2')] });
  try {
    const note = createNote(store, 't2');
    const result = await deliverNotes([note], store, repo);

    assert.equal(result.delivered, true);
    assert.equal(result.error, undefined);
    assert.equal(store.getNote(note.id)?.status, 'sent');
    assert.equal(dispatchRows(store)[0]?.status, 'sent');
    assert.deepEqual(await readSends(), [{ terminal: 't2', text: result.payload }]);
  } finally {
    store.close();
  }
});

test('refuses to deliver to a missing pinned terminal without touching another idle terminal', async () => {
  const store = await freshStore({ terminals: [terminal('t1'), terminal('t2')] });
  try {
    await writeState({ terminals: [terminal('t2')] });
    const note = createNote(store, 't1');
    const result = await deliverNotes([note], store, repo);

    assert.equal(result.delivered, false);
    assert.match(result.error || '', /not in this worktree/);
    assert.equal(store.getNote(note.id)?.status, 'draft');
    assert.equal(dispatchRows(store).length, 0);
    assert.deepEqual(await readSends(), []);
  } finally {
    store.close();
  }
});

test('busy terminal queues without sending and a later retry sends exactly once', async () => {
  const store = await freshStore({ terminals: [terminal('t1', 'busy')] });
  try {
    const note = createNote(store, 't1');
    const result = await deliverNotes([note], store, repo);

    assert.equal(result.delivered, false);
    assert.equal(result.error, undefined);
    assert.equal(store.getNote(note.id)?.status, 'queued');
    assert.equal(dispatchRows(store)[0]?.status, 'queued');
    assert.deepEqual(await readSends(), []);

    await retryQueuedDispatches(store, repo);
    assert.deepEqual(await readSends(), []);

    await writeState({ terminals: [terminal('t1')] });
    await retryQueuedDispatches(store, repo);
    await retryQueuedDispatches(store, repo);

    assert.deepEqual(await readSends(), [{ terminal: 't1', text: result.payload }]);
    assert.equal(store.getNote(note.id)?.status, 'sent');
    assert.equal(dispatchRows(store)[0]?.status, 'sent');
  } finally {
    store.close();
  }
});

test('idle race rejection stays queued and sends once after the terminal becomes idle', async () => {
  const store = await freshStore({
    terminals: [terminal('t1', 'idle', { listStatus: 'idle', sendStatus: 'busy' })],
  });
  try {
    const note = createNote(store, 't1');
    const result = await deliverNotes([note], store, repo);

    assert.equal(result.delivered, false);
    assert.equal(result.error, undefined);
    assert.equal(store.getNote(note.id)?.status, 'queued');
    assert.equal(dispatchRows(store)[0]?.status, 'queued');
    assert.deepEqual(await readSends(), []);

    await writeState({ terminals: [terminal('t1', 'idle')] });
    await retryQueuedDispatches(store, repo);
    await retryQueuedDispatches(store, repo);

    assert.deepEqual(await readSends(), [{ terminal: 't1', text: result.payload }]);
    assert.equal(store.getNote(note.id)?.status, 'sent');
    assert.equal(dispatchRows(store)[0]?.status, 'sent');
  } finally {
    store.close();
  }
});

test('cancelling a queued send while retry lists terminals prevents delivery', async () => {
  const store = await freshStore({ terminals: [terminal('t1', 'busy')] });
  try {
    const note = createNote(store, 't1');
    await deliverNotes([note], store, repo);
    const dispatch = dispatchRows(store)[0];
    assert.equal(dispatch?.status, 'queued');

    await writeState({ terminals: [terminal('t1', 'idle')] });
    const retry = retryQueuedDispatches(store, repo);
    store.finishDispatch(dispatch.id, 'cancelled');
    await retry;

    assert.deepEqual(await readSends(), []);
    assert.equal(store.getNote(note.id)?.status, 'draft');
    assert.equal(dispatchRows(store)[0]?.status, 'cancelled');

    await retryQueuedDispatches(store, repo);
    assert.deepEqual(await readSends(), []);
  } finally {
    store.close();
  }
});

test('cancelling a queued Herdr send through the API restores the draft and prevents sending', async () => {
  const store = await freshStore({ terminals: [terminal('t1', 'busy')] });
  const { createApp } = await import('./index.js');
  const app = await createApp(repo, store);
  try {
    const note = createNote(store, 't1');
    await deliverNotes([note], store, repo);
    assert.equal(store.getNote(note.id)?.status, 'queued');

    const response = await app.inject({
      method: 'POST',
      url: `/api/notes/${note.id}/cancel`,
      headers: { host: '127.0.0.1:3000', 'content-type': 'application/json' },
      payload: '{}',
    });
    assert.equal(response.statusCode, 200);
    const body = response.json() as { notes: Note[] };
    assert.equal(body.notes[0]?.status, 'draft');

    await writeState({ terminals: [terminal('t1')] });
    await retryQueuedDispatches(store, repo);
    assert.deepEqual(await readSends(), []);
    assert.equal(store.getNote(note.id)?.status, 'draft');
  } finally {
    await app.close();
    store.close();
  }
});

test('vanished terminal stays queued, never retargets, and recovers only on the pinned address', async () => {
  const store = await freshStore({ terminals: [terminal('t1', 'busy'), terminal('t2')] });
  try {
    const note = createNote(store, 't1');
    const result = await deliverNotes([note], store, repo);
    assert.equal(store.getNote(note.id)?.status, 'queued');

    await writeState({ terminals: [terminal('t1', 'idle', { listed: false }), terminal('t2')] });
    await retryQueuedDispatches(store, repo);
    assert.deepEqual(await readSends(), []);
    assert.equal(store.getNote(note.id)?.status, 'queued');

    await writeState({ terminals: [terminal('t1'), terminal('t2')] });
    await retryQueuedDispatches(store, repo);
    await retryQueuedDispatches(store, repo);
    assert.deepEqual(await readSends(), [{ terminal: 't1', text: result.payload }]);
    assert.equal(store.getNote(note.id)?.status, 'sent');
  } finally {
    store.close();
  }
});

test('cancelling after the pinned terminal vanished recovers the draft without a later wrong send', async () => {
  const store = await freshStore({ terminals: [terminal('t1', 'busy'), terminal('t2')] });
  try {
    const note = createNote(store, 't1');
    await deliverNotes([note], store, repo);
    const dispatch = dispatchRows(store)[0];

    await writeState({ terminals: [terminal('t1', 'idle', { listed: false }), terminal('t2')] });
    await retryQueuedDispatches(store, repo);
    assert.deepEqual(await readSends(), []);

    assert.equal(store.finishDispatch(dispatch.id, 'cancelled')?.status, 'cancelled');
    assert.equal(store.getNote(note.id)?.status, 'draft');

    await writeState({ terminals: [terminal('t1'), terminal('t2')] });
    await retryQueuedDispatches(store, repo);
    assert.deepEqual(await readSends(), []);
    assert.equal(store.getNote(note.id)?.status, 'draft');
  } finally {
    store.close();
  }
});

test('queued dispatch survives a store restart and sends once when the pinned terminal is idle', async () => {
  let store = await freshStore({ terminals: [terminal('t1', 'busy')] });
  let note: Note;
  try {
    note = createNote(store, 't1');
    await deliverNotes([note], store, repo);
    assert.equal(store.getNote(note.id)?.status, 'queued');
    store.close();
  } catch (error) {
    store.close();
    throw error;
  }

  store = await openStore(repo);
  try {
    await writeState({ terminals: [terminal('t1')] });
    await retryQueuedDispatches(store, repo);
    await retryQueuedDispatches(store, repo);

    const sends = await readSends();
    assert.equal(sends.length, 1);
    assert.equal(sends[0]?.terminal, 't1');
    assert.equal(store.getNote(note.id)?.status, 'sent');
    assert.equal(dispatchRows(store)[0]?.status, 'sent');
  } finally {
    store.close();
  }
});

test('restart does not replay an in-flight Herdr send', async () => {
  let store = await freshStore({ terminals: [terminal('t1', 'busy')] });
  let note: Note;
  let dispatchId: string;
  try {
    note = createNote(store, 't1');
    await deliverNotes([note], store, repo);
    dispatchId = dispatchRows(store)[0].id;
    assert.equal(store.claimDispatch(dispatchId), true);
    store.close();
  } catch (error) {
    store.close();
    throw error;
  }

  store = await openStore(repo);
  try {
    await writeState({ terminals: [terminal('t1')] });
    await retryQueuedDispatches(store, repo);

    assert.deepEqual(await readSends(), []);
    assert.equal(store.getDispatch(dispatchId)?.status, 'failed');
    assert.match(store.getDispatch(dispatchId)?.error || '', /interrupted/);
    assert.equal(store.getNote(note.id)?.status, 'error');
  } finally {
    store.close();
  }
});

test('non-precondition send failures fail once and are not retried automatically', async () => {
  const store = await freshStore({
    terminals: [terminal('t1', 'idle', { sendError: { kind: 'internal', message: 'send exploded' } })],
  });
  try {
    const note = createNote(store, 't1');
    const result = await deliverNotes([note], store, repo);

    assert.equal(result.delivered, false);
    assert.match(result.error || '', /send exploded/);
    assert.equal(store.getNote(note.id)?.status, 'error');
    assert.equal(dispatchRows(store)[0]?.status, 'failed');
    assert.deepEqual(await readSends(), []);

    await writeState({ terminals: [terminal('t1')] });
    await retryQueuedDispatches(store, repo);
    assert.deepEqual(await readSends(), []);
    assert.equal(store.getNote(note.id)?.status, 'error');
  } finally {
    store.close();
  }
});

test('lists only in-repo terminals with a reported status', async () => {
  await writeState({
    terminals: [
      terminal('t1'),
      terminal('t2', 'idle', { cwd: join(fixtureDir, 'elsewhere') }),
      terminal('t4', 'done', { cwd: join(fixtureDir, 'elsewhere'), foreground: { cwd: repo, name: 'pi' } }),
      { address: 't3', cwd: repo, status: undefined },
    ],
  });
  const result = await herdrSessions(repo);
  assert.equal(result.available, true);
  assert.deepEqual(result.sessions.map(session => session.address), ['t1', 't4']);
});

test('delivers immediately to a terminal in done state without if idle precondition', async () => {
  const store = await freshStore({
    terminals: [terminal('t-done', 'done', { cwd: join(fixtureDir, 'elsewhere'), foreground: { cwd: repo, name: 'codex' } })],
  });
  try {
    const note = createNote(store, 't-done', 'Apply fix');
    const result = await deliverNotes([note], store, repo);

    assert.equal(result.delivered, true);
    assert.equal(result.error, undefined);
    assert.equal(store.getNote(note.id)?.status, 'sent');
    assert.deepEqual(await readRawSends(), [{ terminal: 't-done', text: result.payload, if: null }]);
  } finally {
    store.close();
  }
});
