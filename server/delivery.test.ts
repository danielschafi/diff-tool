import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { feedbackPayload, noteVersion, previewDelivery, StalePreviewError } from './delivery.js';
import { openStore } from './store.js';
import type { DeliveryPreviewResponse, Note, StaleSendResponse } from '../shared/types.js';

let counter = 0;

function note(overrides: Partial<Note> & Pick<Note, 'mode' | 'body' | 'anchor'>): Note {
  counter += 1;
  return {
    id: `n${counter}`,
    reviewId: 'review',
    status: 'sent',
    answer: null,
    reply: null,
    createdAt: '2024-01-01T00:00:00Z',
    updatedAt: '2024-01-01T00:00:00Z',
    sessionId: 'local',
    ...overrides,
  } as Note;
}

const originalCwd = process.cwd();
const fixtureDir = await mkdtemp(join(tmpdir(), 'diff-tool delivery test-'));
const sharedRepo = join(fixtureDir, 'repo');
execFileSync('git', ['init', '-q', sharedRepo]);
const mockHc = fileURLToPath(new URL('../integrations/herdr/mock-hc.mjs', import.meta.url));
await writeFile(join(fixtureDir, 'package.json'), '{"type":"module"}\n');
await writeFile(join(fixtureDir, 'connect.js'), `import ${JSON.stringify(pathToFileURL(mockHc).href)};\n`);
process.chdir(fixtureDir);
process.env.DIFF_TOOL_HC_COMMAND = process.execPath;
process.env.MOCK_HC_CWD = sharedRepo;

const { createApp } = await import('./index.js');

after(async () => {
  const { closeHerdr } = await import('./herdr.js');
  closeHerdr();
  process.chdir(originalCwd);
  await rm(fixtureDir, { recursive: true, force: true, maxRetries: 10 });
});

async function startServerHarness(t: test.TestContext, options: { token?: string } = {}) {
  const previousToken = process.env.DIFF_TOOL_TOKEN;
  process.env.DIFF_TOOL_TOKEN = options.token ?? '';

  const store = await openStore(sharedRepo);
  store.db.exec('DELETE FROM dispatches; DELETE FROM notes;');
  const app = await createApp(sharedRepo, store);

  t.after(async () => {
    process.env.DIFF_TOOL_TOKEN = previousToken ?? '';
    await app.close();
    store.close();
  });

  async function api<T>(path: string, init: { method?: string; body?: unknown; headers?: Record<string, string> } = {}): Promise<{ status: number; data: T }> {
    const headers: Record<string, string> = {
      host: '127.0.0.1:3000',
      ...(options.token ? { 'x-diff-tool-token': options.token } : {}),
      ...(init.body !== undefined ? { 'content-type': 'application/json' } : {}),
      ...init.headers,
    };
    const res = await app.inject({
      method: (init.method ?? (init.body !== undefined ? 'POST' : 'GET')) as 'GET' | 'POST' | 'PATCH' | 'DELETE',
      url: path,
      headers,
      payload: init.body !== undefined ? JSON.stringify(init.body) : undefined,
    });
    const data = res.json() as T;
    return { status: res.statusCode, data };
  }

  function dispatchCount(): number {
    const row = store.db.prepare('SELECT COUNT(*) AS count FROM dispatches').get() as { count: number };
    return Number(row.count);
  }

  return { repo: sharedRepo, store, api, dispatchCount };
}

test('payload tells the agent the exact lines, selected code, and how to answer', () => {
  const hash = createHash('sha256').update('first\nsecond', 'utf8').digest('hex').slice(0, 8);
  const payload = feedbackPayload([
    note({
      id: 'q1',
      mode: 'ask',
      body: 'Why is this line here?',
      anchor: {
        path: 'src/app.ts', newLine: 12, endNewLine: 13, side: 'new',
        revision: 'abc123', originalText: 'first\nsecond',
      },
    }),
    note({
      id: 'r1',
      mode: 'change',
      body: 'Rename this helper.',
      anchor: {
        path: 'lib/old.ts', oldLine: 5, endOldLine: 6, side: 'old',
        originalText: 'gone()\nnow()', worktree: '/tmp/review',
      },
    }),
  ]);

  assert.equal(payload.indexOf('Diff Tool review feedback. Each item names a file'), 0);
  assert.equal(payload.split('Diff Tool review feedback').length, 2);

  const [question, request] = payload.split('\n\n').slice(1);
  assert.ok(question.startsWith('[Question q1] src/app.ts, new lines 12-13'));
  assert.match(question, /Question: Why is this line here\?/);
  assert.match(question, /Selected code:\nfirst\nsecond/);
  assert.match(question, new RegExp(`Line check: 12#${hash} `));
  assert.match(question, /Diff revision: abc123/);
  assert.match(question, /Answer with question ID q1: call the diff_tool_answer MCP tool, or run `diff-tool answer q1 --text "<your answer>"`\.$/);

  assert.ok(request.startsWith('[Change request r1] lib/old.ts, old lines 5-6 (shown as deleted)'));
  assert.match(request, /Review worktree: \/tmp\/review\. Use this folder for this item\./);
  assert.match(request, /Report the result with request ID r1: call the diff_tool_reply MCP tool, or run `diff-tool reply r1 --text "<summary>"`\.$/);
});

test('pi notes keep the short noteId instruction', () => {
  const payload = feedbackPayload([
    note({ mode: 'change', body: 'Fix it', sessionId: 'pi:abcd1234', anchor: { path: 'a.ts', newLine: 3, side: 'new' } }),
  ]);
  assert.match(payload, /\nUse diff_tool_reply with noteId n\d+\.$/);
  assert.doesNotMatch(payload, /MCP tool/);
});

test('noteVersion is deterministic across anchor key ordering and changes on edits', () => {
  const a = note({
    id: 'nv1',
    status: 'draft',
    mode: 'ask',
    body: 'Why?',
    sessionId: 't1',
    anchor: { path: 'src/a.ts', newLine: 4, side: 'new', originalText: 'x' },
  });
  const reorderedAnchor = note({
    id: 'nv1',
    status: 'draft',
    mode: 'ask',
    body: 'Why?',
    sessionId: 't1',
    anchor: { originalText: 'x', side: 'new', newLine: 4, path: 'src/a.ts' },
  });
  const edited = { ...a, body: 'Updated?' };

  assert.equal(noteVersion(a), noteVersion(reorderedAnchor));
  assert.notEqual(noteVersion(a), noteVersion(edited));
});

test('previewDelivery reports destination, canSend, and validation errors', () => {
  const herdrDraft = note({ id: 'h1', status: 'draft', mode: 'ask', body: 'Why?', sessionId: 't1', anchor: { path: 'a.ts', newLine: 1 } });
  const copyDraft = note({ id: 'c1', status: 'draft', mode: 'ask', body: 'Copy?', sessionId: null, anchor: { path: 'a.ts', newLine: 2 } });
  const sentNote = note({ id: 's1', status: 'sent', mode: 'ask', body: 'Done', sessionId: 't1', anchor: { path: 'a.ts', newLine: 3 } });

  const herdrPreview = previewDelivery([herdrDraft]);
  assert.equal(herdrPreview.destination, 'herdr');
  assert.equal(herdrPreview.sessionId, 't1');
  assert.equal(herdrPreview.canSend, true);
  assert.equal(herdrPreview.error, undefined);
  assert.equal(herdrPreview.versions.h1, noteVersion(herdrDraft));

  const copyPreview = previewDelivery([copyDraft]);
  assert.equal(copyPreview.destination, 'copy');
  assert.equal(copyPreview.sessionId, null);
  assert.equal(copyPreview.canSend, false);
  assert.equal(copyPreview.error, 'Choose one agent session to send to');

  const sentPreview = previewDelivery([herdrDraft, sentNote]);
  assert.equal(sentPreview.destination, 'herdr');
  assert.equal(sentPreview.canSend, false);
  assert.equal(sentPreview.error, 'One or more items were already sent or queued');
});

test('POST /api/notes/preview returns exact payload with zero side effects and reports mixed destinations', async t => {
  const { api, dispatchCount } = await startServerHarness(t);

  const created1 = await api<{ note: Note }>('/api/notes', {
    body: { reviewId: 'r1', mode: 'ask', body: 'Why?', anchor: { path: 'a.ts', newLine: 1 }, sessionId: 't1' },
  });
  assert.equal(created1.status, 201);
  const created2 = await api<{ note: Note }>('/api/notes', {
    body: { reviewId: 'r1', mode: 'change', body: 'Fix', anchor: { path: 'b.ts', newLine: 2 }, sessionId: 't2' },
  });
  assert.equal(created2.status, 201);
  const createdCopy = await api<{ note: Note }>('/api/notes', {
    body: { reviewId: 'r1', mode: 'ask', body: 'Manual?', anchor: { path: 'c.ts', newLine: 3 } },
  });
  assert.equal(createdCopy.status, 201);

  const single = await api<DeliveryPreviewResponse>('/api/notes/preview', {
    body: { ids: [created1.data.note.id] },
  });
  assert.equal(single.status, 200);
  assert.equal(single.data.payload, feedbackPayload([created1.data.note]));
  assert.equal(single.data.versions[created1.data.note.id], noteVersion(created1.data.note));
  assert.equal(single.data.sessionId, 't1');
  assert.equal(single.data.destination, 'herdr');
  assert.equal(single.data.canSend, true);
  assert.equal(single.data.error, undefined);

  const copy = await api<DeliveryPreviewResponse>('/api/notes/preview', {
    body: { ids: [createdCopy.data.note.id] },
  });
  assert.equal(copy.status, 200);
  assert.equal(copy.data.destination, 'copy');
  assert.equal(copy.data.sessionId, null);
  assert.equal(copy.data.canSend, false);
  assert.equal(copy.data.error, 'Choose one agent session to send to');

  const mixed = await api<DeliveryPreviewResponse>('/api/notes/preview', {
    body: { ids: [created1.data.note.id, created2.data.note.id] },
  });
  assert.equal(mixed.status, 200);
  assert.equal(mixed.data.payload, feedbackPayload([created1.data.note, created2.data.note]));
  assert.equal(mixed.data.canSend, false);
  assert.equal(mixed.data.sessionId, null);
  assert.equal(mixed.data.destination, 'copy');
  assert.equal(mixed.data.error, 'Choose one agent session to send to');

  const listed = await api<{ notes: Note[] }>('/api/notes?reviewId=r1');
  assert.equal(listed.status, 200);
  assert.ok(listed.data.notes.every(n => n.status === 'draft'));
  assert.equal(dispatchCount(), 0);
});

test('POST /api/notes/preview enforces token, origin, and Pi authorization guards and 404s missing notes', async t => {
  const token = 'secret-test-token';
  const { api } = await startServerHarness(t, { token });

  const piSession = `pi:${'a'.repeat(32)}`;
  const piSecret = 'b'.repeat(64);
  const piConnect = await api<{ browser: string }>('/api/pi/connect', {
    headers: { 'x-diff-tool-agent': piSecret },
    body: { session: piSession },
  });
  assert.equal(piConnect.status, 200);
  const browserToken = piConnect.data.browser;

  const piNote = await api<{ note: Note }>('/api/notes', {
    headers: { 'x-diff-tool-review': browserToken },
    body: { reviewId: 'r1', mode: 'change', body: 'Pi change', anchor: { path: 'p.ts', newLine: 5 }, sessionId: piSession },
  });
  assert.equal(piNote.status, 201);

  const missingToken = await api<{ error: string }>('/api/notes/preview', {
    headers: { 'x-diff-tool-token': 'wrong', 'x-diff-tool-review': browserToken },
    body: { ids: [piNote.data.note.id] },
  });
  assert.equal(missingToken.status, 403);

  const crossOrigin = await api<{ error: string }>('/api/notes/preview', {
    headers: { origin: 'http://evil.example', 'x-diff-tool-review': browserToken },
    body: { ids: [piNote.data.note.id] },
  });
  assert.equal(crossOrigin.status, 403);

  const unauthorizedPi = await api<{ error: string }>('/api/notes/preview', {
    body: { ids: [piNote.data.note.id] },
  });
  assert.equal(unauthorizedPi.status, 404);

  const missingNote = await api<{ error: string }>('/api/notes/preview', {
    body: { ids: ['does-not-exist'] },
  });
  assert.equal(missingNote.status, 404);

  const badIds = await api<{ error: string }>('/api/notes/preview', {
    body: { ids: [] },
  });
  assert.equal(badIds.status, 400);

  const authorizedPi = await api<DeliveryPreviewResponse>('/api/notes/preview', {
    headers: { 'x-diff-tool-review': browserToken },
    body: { ids: [piNote.data.note.id] },
  });
  assert.equal(authorizedPi.status, 200);
  assert.equal(authorizedPi.data.destination, 'pi');
  assert.equal(authorizedPi.data.sessionId, piSession);
  assert.equal(authorizedPi.data.canSend, true);
});

test('single and batch send succeed when matching expectedVersion(s) and expectedPayload', async t => {
  const { api, dispatchCount } = await startServerHarness(t);

  const n1 = (await api<{ note: Note }>('/api/notes', {
    body: { reviewId: 'r1', mode: 'ask', body: 'First?', anchor: { path: 'a.ts', newLine: 1 }, sessionId: 't1' },
  })).data.note;
  const n2 = (await api<{ note: Note }>('/api/notes', {
    body: { reviewId: 'r1', mode: 'change', body: 'Second', anchor: { path: 'b.ts', newLine: 2 }, sessionId: 't1' },
  })).data.note;
  const n3 = (await api<{ note: Note }>('/api/notes', {
    body: { reviewId: 'r1', mode: 'ask', body: 'Third?', anchor: { path: 'c.ts', newLine: 3 }, sessionId: 't1' },
  })).data.note;

  const singlePreview = (await api<DeliveryPreviewResponse>('/api/notes/preview', {
    body: { ids: [n1.id] },
  })).data;
  const singleSend = await api<{ note: Note; payload: string; delivered: boolean; error?: string }>(`/api/notes/${n1.id}/send`, {
    body: {
      expectedVersion: singlePreview.versions[n1.id],
      expectedSessionId: singlePreview.sessionId,
      expectedPayload: singlePreview.payload,
    },
  });
  assert.equal(singleSend.status, 200);
  assert.equal(singleSend.data.delivered, true);
  assert.equal(singleSend.data.note.status, 'sent');
  assert.equal(singleSend.data.payload, singlePreview.payload);
  assert.equal(dispatchCount(), 1);

  const batchPreview = (await api<DeliveryPreviewResponse>('/api/notes/preview', {
    body: { ids: [n2.id, n3.id] },
  })).data;
  const batchSend = await api<{ notes: Note[]; payload: string; delivered: boolean; error?: string }>('/api/notes/send-batch', {
    body: {
      ids: [n2.id, n3.id],
      expectedVersions: batchPreview.versions,
      expectedSessionId: batchPreview.sessionId,
      expectedPayload: batchPreview.payload,
    },
  });
  assert.equal(batchSend.status, 200);
  assert.equal(batchSend.data.delivered, true);
  assert.deepEqual(batchSend.data.notes.map(n => n.status), ['sent', 'sent']);
  assert.equal(batchSend.data.payload, batchPreview.payload);
  assert.equal(dispatchCount(), 2);
});

test('editing a note after preview causes single and batch send to fail with 409 and zero dispatches', async t => {
  const { api, dispatchCount } = await startServerHarness(t);

  const n1 = (await api<{ note: Note }>('/api/notes', {
    body: { reviewId: 'r1', mode: 'ask', body: 'Before edit', anchor: { path: 'a.ts', newLine: 1 }, sessionId: 't1' },
  })).data.note;
  const n2 = (await api<{ note: Note }>('/api/notes', {
    body: { reviewId: 'r1', mode: 'change', body: 'Batch item', anchor: { path: 'b.ts', newLine: 2 }, sessionId: 't1' },
  })).data.note;

  const singlePreview = (await api<DeliveryPreviewResponse>('/api/notes/preview', {
    body: { ids: [n1.id] },
  })).data;
  const batchPreview = (await api<DeliveryPreviewResponse>('/api/notes/preview', {
    body: { ids: [n1.id, n2.id] },
  })).data;

  const edited = await api<{ note: Note }>(`/api/notes/${n1.id}`, {
    method: 'PATCH',
    body: { body: 'After edit' },
  });
  assert.equal(edited.status, 200);

  const staleSingle = await api<StaleSendResponse>(`/api/notes/${n1.id}/send`, {
    body: { expectedVersion: singlePreview.versions[n1.id] },
  });
  assert.equal(staleSingle.status, 409);
  assert.deepEqual(staleSingle.data, {
    error: 'Preview is stale; refresh preview before sending',
    stale: true,
  });

  const stalePayload = await api<StaleSendResponse>(`/api/notes/${n1.id}/send`, {
    body: { expectedPayload: singlePreview.payload },
  });
  assert.equal(stalePayload.status, 409);
  assert.equal(stalePayload.data.stale, true);

  const staleSession = await api<StaleSendResponse>(`/api/notes/${n1.id}/send`, {
    body: { expectedSessionId: 'other-session' },
  });
  assert.equal(staleSession.status, 409);
  assert.equal(staleSession.data.stale, true);

  const staleBatch = await api<StaleSendResponse>('/api/notes/send-batch', {
    body: { ids: [n1.id, n2.id], expectedVersions: batchPreview.versions },
  });
  assert.equal(staleBatch.status, 409);
  assert.deepEqual(staleBatch.data, {
    error: 'Preview is stale; refresh preview before sending',
    stale: true,
  });

  assert.equal(dispatchCount(), 0);
  const notesAfter = (await api<{ notes: Note[] }>('/api/notes?reviewId=r1')).data.notes;
  assert.deepEqual(notesAfter.map(n => n.status), ['draft', 'draft']);
});

test('legacy send callers without expected* fields still work unchanged', async t => {
  const { api, dispatchCount } = await startServerHarness(t);

  const n1 = (await api<{ note: Note }>('/api/notes', {
    body: { reviewId: 'r1', mode: 'ask', body: 'Legacy single', anchor: { path: 'a.ts', newLine: 1 }, sessionId: 't1' },
  })).data.note;
  const n2 = (await api<{ note: Note }>('/api/notes', {
    body: { reviewId: 'r1', mode: 'change', body: 'Legacy batch 1', anchor: { path: 'b.ts', newLine: 2 }, sessionId: 't1' },
  })).data.note;
  const n3 = (await api<{ note: Note }>('/api/notes', {
    body: { reviewId: 'r1', mode: 'ask', body: 'Legacy batch 2', anchor: { path: 'c.ts', newLine: 3 }, sessionId: 't1' },
  })).data.note;

  const singleSend = await api<{ note: Note; delivered: boolean }>(`/api/notes/${n1.id}/send`, {
    method: 'POST',
  });
  assert.equal(singleSend.status, 200);
  assert.equal(singleSend.data.delivered, true);
  assert.equal(singleSend.data.note.status, 'sent');

  const batchSend = await api<{ notes: Note[]; delivered: boolean }>('/api/notes/send-batch', {
    body: { ids: [n2.id, n3.id] },
  });
  assert.equal(batchSend.status, 200);
  assert.equal(batchSend.data.delivered, true);
  assert.deepEqual(batchSend.data.notes.map(n => n.status), ['sent', 'sent']);
  assert.equal(dispatchCount(), 2);
});

test('enqueueDispatch rejects stale snapshot atomically inside SQLite transaction', async t => {
  const { store, dispatchCount } = await startServerHarness(t);
  const created = store.createNote({
    reviewId: 'r1',
    mode: 'change',
    body: 'Initial body',
    anchor: { path: 'a.ts', newLine: 1 },
    sessionId: 't1',
  });
  const staleVersion = noteVersion(created);

  // Concurrent edit happens after preview / before enqueueDispatch commits.
  store.updateNote(created.id, { body: 'Edited concurrently' });

  assert.throws(
    () => store.enqueueDispatch([created], 't1', feedbackPayload([created]), { expectedVersions: { [created.id]: staleVersion } }),
    error => error instanceof StalePreviewError && error.stale === true,
  );
  assert.equal(dispatchCount(), 0);
  assert.equal(store.getNote(created.id)?.status, 'draft');
});

test('manual preview and reverse responses preserve note identity and review scope across a commit', async t => {
  const { api, repo, dispatchCount } = await startServerHarness(t);
  const git = (...args: string[]) => execFileSync('git', args, { cwd: repo, encoding: 'utf8' }).trim();
  git('config', 'user.name', 'Review Test');
  git('config', 'user.email', 'review@example.invalid');
  await writeFile(join(repo, 'review-flow.ts'), 'const a = 1;\n');
  git('add', 'review-flow.ts');
  git('commit', '-qm', 'base');
  await writeFile(join(repo, 'review-flow.ts'), 'const a = 2;\n');
  const diff = await api<{ id: string }>('/api/diff?source=worktree');
  assert.equal(diff.status, 200);
  const reviewId = diff.data.id;
  const [question, request] = await Promise.all([
    api<{ note: Note }>('/api/notes', { body: { reviewId, mode: 'ask', sessionId: 't1', body: 'Why change a?', anchor: { path: 'review-flow.ts', newLine: 1 } } }),
    api<{ note: Note }>('/api/notes', { body: { reviewId, mode: 'change', sessionId: 't2', body: 'Rename a', anchor: { path: 'review-flow.ts', newLine: 1 } } }),
  ]);
  assert.equal(question.status, 201);
  assert.equal(request.status, 201);
  const ids = [question.data.note.id, request.data.note.id];
  const preview = await api<DeliveryPreviewResponse>('/api/notes/preview', { body: { ids } });
  assert.equal(preview.status, 200);
  assert.equal(preview.data.destination, 'copy');
  assert.equal(preview.data.canSend, false);
  assert.equal(preview.data.payload, feedbackPayload([question.data.note, request.data.note]));
  for (const id of ids) assert.ok(preview.data.payload.includes(id));
  assert.equal(dispatchCount(), 0);
  git('add', 'review-flow.ts');
  git('commit', '-qm', 'reviewed change');
  await writeFile(join(repo, 'review-flow.ts'), 'const a = 3;\n');
  const nextDiff = await api<{ id: string }>('/api/diff?source=worktree');
  assert.equal(nextDiff.data.id, reviewId);
  const edit = await api<{ note: Note }>(`/api/notes/${question.data.note.id}`, { method: 'PATCH', body: { body: 'Why did a change?' } });
  assert.equal(edit.status, 200);
  assert.equal(edit.data.note.id, ids[0]);
  const reply = await api<{ note: Note }>('/api/replies', { body: { noteId: ids[1], reply: 'Renamed.' } });
  const answer = await api<{ note: Note }>('/api/answers', { body: { noteId: ids[0], answer: 'It matches the new API.' } });
  assert.equal(reply.status, 200);
  assert.equal(answer.status, 200);
  const listed = await api<{ notes: Note[] }>(`/api/notes?reviewId=${encodeURIComponent(reviewId)}`);
  assert.deepEqual(listed.data.notes.map(n => n.id).sort(), [...ids].sort());
  assert.equal(listed.data.notes.find(n => n.id === ids[0])?.answer, 'It matches the new API.');
  assert.equal(listed.data.notes.find(n => n.id === ids[1])?.reply, 'Renamed.');
  assert.equal(listed.data.notes.find(n => n.id === ids[0])?.sessionId, 't1');
  assert.equal(listed.data.notes.find(n => n.id === ids[1])?.sessionId, 't2');
  const unrelated = await api<{ notes: Note[] }>('/api/notes?reviewId=unrelated-review');
  assert.deepEqual(unrelated.data.notes, []);
  assert.equal(dispatchCount(), 0);
});
