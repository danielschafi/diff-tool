// End-to-end fake Pi delivery coverage against the built Node service.
// Two throwaway Pi bridges connect to one disposable repository. The test
// covers scoped reads and writes, preview reservations, direct poll/ack
// delivery, reply routing, unavailable sessions and revoked browser access.
// It never talks to a real Pi session or Herdr agent.
//
// Run:
//   node --test scripts/gpui/pi-delivery.test.mjs
// The built server must exist at dist/server/index.js (run "npm run build").

import assert from 'node:assert/strict';
import { execFile, spawn } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { existsSync } from 'node:fs';
import { mkdir, mkdtemp, realpath, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { fixtureEnv } from './fixture.mjs';

const exec = promisify(execFile);
const projectRoot = fileURLToPath(new URL('../../', import.meta.url));
const serverEntry = join(projectRoot, 'dist', 'server', 'index.js');
const token = 'pi-delivery-test-token';

async function createDeliveryFixture(parent) {
  const dir = join(parent, 'pi-delivery-repo');
  await mkdir(join(dir, 'src'), { recursive: true });
  const env = fixtureEnv();
  const git = args => exec('git', args, { cwd: dir, env });
  const snapshotTree = async () => {
    const indexPath = join(dir, '.git', `snapshot-index-${randomBytes(4).toString('hex')}`);
    const snapshotEnv = { ...env, GIT_INDEX_FILE: indexPath };
    try {
      await exec('git', ['read-tree', 'HEAD'], { cwd: dir, env: snapshotEnv });
      await exec('git', ['add', '-A', '--'], { cwd: dir, env: snapshotEnv });
      return (await exec('git', ['write-tree'], { cwd: dir, env: snapshotEnv })).stdout.trim();
    } finally {
      await rm(indexPath, { force: true });
    }
  };

  await git(['init', '--template=', '-b', 'main']);
  await mkdir(join(dir, 'src'), { recursive: true });
  await writeFile(join(dir, 'src', 'greeting.ts'), [
    'export function greet(name: string): string {',
    '  return `Hello, ${name}.`;',
    '}',
    '',
  ].join('\n'));
  await git(['add', 'src/greeting.ts']);
  await git(['-c', 'user.name=Diff Tool Pi Test', '-c', 'user.email=pi-test@example.invalid',
    'commit', '-m', 'Pi delivery fixture base']);
  const beforeTree = (await git(['rev-parse', 'HEAD^{tree}'])).stdout.trim();
  await writeFile(join(dir, 'src', 'greeting.ts'), [
    'export function greet(name: string): string {',
    '  return `Hello, ${name.trim()}.`;',
    '}',
    '',
  ].join('\n'));
  const afterTree = await snapshotTree();
  return { dir: await realpath(dir), beforeTree, afterTree };
}

async function startBuiltServer(repo) {
  if (!existsSync(serverEntry)) {
    throw new Error(`Built server missing at ${serverEntry}; run "npm run build" first`);
  }
  const child = spawn(process.execPath, [serverEntry], {
    cwd: projectRoot,
    env: {
      ...fixtureEnv(),
      HOST: '127.0.0.1',
      PORT: '0',
      DIFF_TOOL_MANAGED: '1',
      DIFF_TOOL_REPO: repo,
      DIFF_TOOL_TOKEN: token,
      DIFF_TOOL_HC_COMMAND: join(repo, '.git', 'no-live-agent'),
      DIFF_TOOL_CLIENT_DIST: join(repo, '.git', 'no-client-dist'),
      DIFF_TOOL_NO_OPEN: '1',
    },
    stdio: ['ignore', 'ignore', 'pipe', 'ipc'],
  });
  let stderr = '';
  child.stderr.setEncoding('utf8');
  child.stderr.on('data', chunk => { stderr = (stderr + chunk).slice(-4000); });

  const port = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => finish(new Error(`Server did not start within 30s: ${stderr}`)), 30_000);
    const finish = (error, value) => {
      clearTimeout(timer);
      child.off('message', onMessage);
      child.off('error', onError);
      child.off('exit', onExit);
      if (error) {
        child.kill();
        reject(error);
      } else resolve(value);
    };
    const onMessage = value => finish(null, value);
    const onError = error => finish(error);
    const onExit = (code, signal) =>
      finish(new Error(`Server exited during startup (${code ?? signal}): ${stderr}`));
    child.once('message', onMessage);
    child.once('error', onError);
    child.once('exit', onExit);
  });
  try { child.disconnect(); } catch { /* The startup IPC channel is already closed. */ }
  if (typeof port !== 'number' || !Number.isInteger(port) || port <= 0) {
    child.kill();
    throw new Error(`Unexpected startup port: ${JSON.stringify(port)}`);
  }
  return { child, url: `http://127.0.0.1:${port}` };
}

async function stopBuiltServer(server) {
  if (!server) return;
  const { child } = server;
  if (child.exitCode !== null || child.signalCode !== null) return;
  child.kill('SIGTERM');
  let timer;
  await Promise.race([
    once(child, 'exit'),
    new Promise(resolve => { timer = setTimeout(resolve, 5000); }),
  ]);
  clearTimeout(timer);
  if (child.exitCode === null && child.signalCode === null) {
    child.kill('SIGKILL');
    await once(child, 'exit').catch(() => {});
  }
  child.stderr?.destroy();
}

async function request(baseUrl, path, { method = 'GET', headers = {}, body } = {}) {
  const finalHeaders = { 'x-diff-tool-token': token, ...headers };
  if (body !== undefined) finalHeaders['content-type'] = 'application/json';
  const response = await fetch(baseUrl + path, {
    method,
    headers: finalHeaders,
    ...(body !== undefined ? { body: JSON.stringify(body) } : {}),
    redirect: 'error',
    signal: AbortSignal.timeout(15_000),
  });
  const text = await response.text();
  let data = null;
  if (text) {
    try { data = JSON.parse(text); } catch { data = text; }
  }
  return { status: response.status, body: data };
}

function createFakeBridge(baseUrl, sessionId) {
  // Random throwaway agent secret; tests never reuse real credentials.
  const secret = randomBytes(32).toString('hex');
  const browser = createHash('sha256').update(secret).digest('hex');
  const reviewHeaders = { 'x-diff-tool-review': browser };
  const agentHeaders = { 'x-diff-tool-agent': secret };

  async function action(name, data = {}) {
    return request(baseUrl, `/api/pi/${name}`, {
      method: 'POST',
      headers: agentHeaders,
      body: { session: sessionId, ...data },
    });
  }

  async function connect() {
    const result = await action('connect');
    assert.equal(result.status, 200, `connect ${sessionId}`);
    assert.equal(result.body.browser, browser, 'connect returns the secret hash as browser token');
    return result;
  }

  return {
    sessionId,
    browser,
    reviewHeaders,
    action,
    connect,
    async ping() { return action('ping'); },
    async poll() {
      const result = await action('poll');
      assert.equal(result.status, 200, `poll ${sessionId}`);
      return result.body.review;
    },
    async ack(id, success) { return action('ack', { id, success }); },
    async respond(id, text) { return action('respond', { id, text }); },
    async capture(before, after, label) {
      const result = await action('capture', { before, after, label });
      assert.equal(result.status, 200, `capture ${sessionId}`);
      return result.body.id;
    },
    async close() { return action('close'); },
  };
}

async function browserRequest(baseUrl, bridge, path, options = {}) {
  return request(baseUrl, path, {
    ...options,
    headers: { ...(bridge ? bridge.reviewHeaders : {}), ...(options.headers || {}) },
  });
}

const anchor = {
  path: 'src/greeting.ts',
  newLine: 2,
  side: 'new',
  originalText: '  return `Hello, ${name.trim()}.`;',
};

function browserNotes(result) {
  assert.equal(result.status, 200, 'list notes status');
  assert.ok(Array.isArray(result.body?.notes), 'notes response');
  return result.body.notes;
}

test('two private Pi sessions: reservations, delivery, replies, privacy and revocation', async t => {
  const parent = await mkdtemp(join(tmpdir(), 'diff-tool-pi-delivery-'));
  let server;
  t.after(async () => {
    await stopBuiltServer(server);
    await rm(parent, { recursive: true, force: true, maxRetries: 10 });
  });

  const repo = await createDeliveryFixture(parent);
  server = await startBuiltServer(repo.dir);
  const baseUrl = server.url;

  const diff = await request(baseUrl, '/api/diff?source=worktree');
  assert.equal(diff.status, 200, 'worktree diff status');
  const reviewId = diff.body.id;
  assert.match(reviewId, /^[0-9a-f]{24}$/);

  const sessionA = `pi:${randomBytes(16).toString('hex')}`;
  const sessionB = `pi:${randomBytes(16).toString('hex')}`;
  const sessionUnknown = `pi:${randomBytes(16).toString('hex')}`;
  let A = createFakeBridge(baseUrl, sessionA);
  let B = createFakeBridge(baseUrl, sessionB);
  const unknown = createFakeBridge(baseUrl, sessionUnknown);
  const unconnected = createFakeBridge(baseUrl, `pi:${randomBytes(16).toString('hex')}`);

  await A.connect();
  await B.connect();

  // Capture privacy: Pi turns stay behind the originating review token.
  const turnA = await A.capture(repo.beforeTree, repo.afterTree, 'Pi A turn');
  assert.match(turnA, /^[0-9a-f-]{36}$/i);
  const reconnectA = await A.action('connect');
  assert.equal(reconnectA.status, 200);
  assert.equal(reconnectA.body.latest, turnA, 'A sees its latest captured turn');
  const connectB = await B.action('connect');
  assert.equal(connectB.status, 200);
  assert.equal(connectB.body.latest, undefined, 'B does not see A latest turn');

  const turnsA = await browserRequest(baseUrl, A, '/api/turns');
  assert.equal(turnsA.status, 200);
  assert.deepEqual(turnsA.body.turns.map(turn => turn.id), [turnA], 'A lists its own turn');
  const turnsB = await browserRequest(baseUrl, B, '/api/turns');
  assert.equal(turnsB.status, 200);
  assert.deepEqual(turnsB.body.turns, [], 'B cannot list A turns');
  const turnDiffA = await browserRequest(baseUrl, A, `/api/diff?source=turn&turnId=${turnA}`);
  assert.equal(turnDiffA.status, 200, 'A reads its own turn diff');
  const turnDiffB = await browserRequest(baseUrl, B, `/api/diff?source=turn&turnId=${turnA}`);
  assert.equal(turnDiffB.status, 404, 'B cannot read A turn diff');

  const bootstrapA = await browserRequest(baseUrl, A, '/api/bootstrap');
  assert.equal(bootstrapA.status, 200);
  assert.deepEqual(bootstrapA.body.sessions.map(session => session.id), [sessionA]);
  const bootstrapB = await browserRequest(baseUrl, B, '/api/bootstrap');
  assert.equal(bootstrapB.status, 200);
  assert.deepEqual(bootstrapB.body.sessions.map(session => session.id), [sessionB]);
  assert.deepEqual(bootstrapB.body.turns, [], 'B bootstrap hides A turns');
  const bootstrapNone = await browserRequest(baseUrl, null, '/api/bootstrap');
  assert.equal(bootstrapNone.status, 200);
  assert.deepEqual(bootstrapNone.body.sessions, [], 'unscoped browser sees no Pi sessions');
  assert.deepEqual(bootstrapNone.body.turns, [], 'unscoped browser sees no Pi turns');

  async function createNote(bridge, options = {}) {
    const body = {
      reviewId,
      mode: options.mode ?? 'change',
      body: options.body ?? 'Fix greeting.',
      anchor: options.anchor ?? anchor,
      ...(options.sessionId !== undefined
        ? { sessionId: options.sessionId }
        : bridge?.sessionId !== undefined
          ? { sessionId: bridge.sessionId }
          : {}),
    };
    const result = await browserRequest(baseUrl, bridge, '/api/notes', { method: 'POST', body });
    return result;
  }

  const askA = await createNote(A, { mode: 'ask', body: 'Why trim here?' });
  assert.equal(askA.status, 201, 'A creates ask note');
  const changeA = await createNote(A, { body: 'Fix greeting for A.' });
  assert.equal(changeA.status, 201, 'A creates change note');
  const noteB = await createNote(B, { body: 'Only B sees this.' });
  assert.equal(noteB.status, 201, 'B creates its own note');
  const askAId = askA.body.note.id;
  const changeAId = changeA.body.note.id;
  const noteBId = noteB.body.note.id;

  // Read privacy: each session sees only its own scoped notes.
  const listA = browserNotes(await browserRequest(baseUrl, A, `/api/notes?reviewId=${reviewId}`));
  assert.deepEqual(listA.map(note => note.id).sort(), [askAId, changeAId].sort(), 'A lists only A notes');
  const listB = browserNotes(await browserRequest(baseUrl, B, `/api/notes?reviewId=${reviewId}`));
  assert.deepEqual(listB.map(note => note.id), [noteBId], 'B lists only B notes');
  const listNone = browserNotes(await browserRequest(baseUrl, null, `/api/notes?reviewId=${reviewId}`));
  assert.deepEqual(listNone, [], 'unscoped browser sees no Pi notes');
  const listUnconnected = browserNotes(await browserRequest(baseUrl, unconnected, `/api/notes?reviewId=${reviewId}`));
  assert.deepEqual(listUnconnected, [], 'unconnected browser token sees no Pi notes');

  // Write privacy: wrong session or unconnected browser cannot create, edit or delete.
  const createForeign = await createNote(A, { body: 'Foreign write.', sessionId: sessionB });
  assert.equal(createForeign.status, 403, 'A cannot create a note for B');
  const createNoReview = await createNote(null, { body: 'No review.', sessionId: sessionA });
  assert.equal(createNoReview.status, 403, 'unscoped browser cannot create a Pi note');
  const createUnconnected = await createNote(unconnected, { body: 'Unknown review.', sessionId: sessionA });
  assert.equal(createUnconnected.status, 403, 'unconnected browser cannot create a Pi note');
  const patchByB = await browserRequest(baseUrl, B, `/api/notes/${changeAId}`, {
    method: 'PATCH', body: { body: 'Hijacked by B.' },
  });
  assert.equal(patchByB.status, 404, 'B cannot edit A note');
  const deleteByB = await browserRequest(baseUrl, B, `/api/notes/${askAId}`, { method: 'DELETE' });
  assert.equal(deleteByB.status, 404, 'B cannot delete A note');
  const listAAfterAttack = browserNotes(await browserRequest(baseUrl, A, `/api/notes?reviewId=${reviewId}`));
  assert.equal(listAAfterAttack.find(note => note.id === changeAId).body, 'Fix greeting for A.');
  assert.ok(listAAfterAttack.some(note => note.id === askAId), 'A ask note still exists');

  // Preview access is scoped; mixed-session previews are denied as foreign notes.
  const previewForeign = await browserRequest(baseUrl, B, '/api/notes/preview', {
    method: 'POST', body: { ids: [askAId, changeAId] },
  });
  assert.equal(previewForeign.status, 404, 'B cannot preview A notes');
  const previewUnscoped = await browserRequest(baseUrl, null, '/api/notes/preview', {
    method: 'POST', body: { ids: [askAId] },
  });
  assert.equal(previewUnscoped.status, 404, 'unscoped browser cannot preview A notes');
  const previewMixed = await browserRequest(baseUrl, A, '/api/notes/preview', {
    method: 'POST', body: { ids: [askAId, noteBId] },
  });
  assert.equal(previewMixed.status, 404, 'A cannot preview mixed foreign note');
  const previewA = await browserRequest(baseUrl, A, '/api/notes/preview', {
    method: 'POST', body: { ids: [askAId, changeAId] },
  });
  assert.equal(previewA.status, 200, 'A previews its own notes');
  assert.equal(previewA.body.sessionId, sessionA);
  assert.equal(previewA.body.destination, 'pi');
  assert.equal(previewA.body.canSend, true);
  assert.ok(previewA.body.versions[askAId] && previewA.body.versions[changeAId], 'preview versions');
  assert.equal(typeof previewA.body.payload, 'string');

  // Stale reservations: edit after preview, wrong destination and wrong payload.
  const staleNote = await createNote(A, { body: 'Stale target before edit.' });
  assert.equal(staleNote.status, 201);
  const staleId = staleNote.body.note.id;
  const previewStale = await browserRequest(baseUrl, A, '/api/notes/preview', {
    method: 'POST', body: { ids: [staleId] },
  });
  assert.equal(previewStale.status, 200);
  const editStale = await browserRequest(baseUrl, A, `/api/notes/${staleId}`, {
    method: 'PATCH', body: { body: 'Stale target after edit.' },
  });
  assert.equal(editStale.status, 200);
  const staleSend = await browserRequest(baseUrl, A, '/api/notes/send-batch', {
    method: 'POST',
    body: {
      ids: [staleId],
      expectedVersions: previewStale.body.versions,
      expectedSessionId: sessionA,
      expectedPayload: previewStale.body.payload,
    },
  });
  assert.equal(staleSend.status, 409, 'stale version is rejected');
  assert.equal(staleSend.body.stale, true);
  assert.equal(await A.poll(), null, 'stale send dispatched nothing for A');
  assert.equal(await B.poll(), null, 'stale send dispatched nothing for B');
  const staleDraft = browserNotes(await browserRequest(baseUrl, A, `/api/notes?reviewId=${reviewId}`))
    .find(note => note.id === staleId);
  assert.equal(staleDraft.status, 'draft', 'stale send leaves note as draft');

  const previewFresh = await browserRequest(baseUrl, A, '/api/notes/preview', {
    method: 'POST', body: { ids: [staleId] },
  });
  assert.equal(previewFresh.status, 200);
  const wrongDestination = await browserRequest(baseUrl, A, '/api/notes/send-batch', {
    method: 'POST',
    body: {
      ids: [staleId],
      expectedVersions: previewFresh.body.versions,
      expectedSessionId: sessionB,
      expectedPayload: previewFresh.body.payload,
    },
  });
  assert.equal(wrongDestination.status, 409, 'wrong preview destination is rejected');
  assert.equal(wrongDestination.body.stale, true);
  const wrongPayload = await browserRequest(baseUrl, A, '/api/notes/send-batch', {
    method: 'POST',
    body: {
      ids: [staleId],
      expectedVersions: previewFresh.body.versions,
      expectedSessionId: sessionA,
      expectedPayload: `${previewFresh.body.payload} tampered`,
    },
  });
  assert.equal(wrongPayload.status, 409, 'wrong preview payload is rejected');
  assert.equal(wrongPayload.body.stale, true);
  assert.equal(await A.poll(), null, 'failed reservations dispatched nothing');
  assert.equal(await B.poll(), null, 'failed reservations leaked nothing to B');

  // Direct delivery of a batch using the exact preview reservation.
  const sendBatch = await browserRequest(baseUrl, A, '/api/notes/send-batch', {
    method: 'POST',
    body: {
      ids: [askAId, changeAId],
      expectedVersions: previewA.body.versions,
      expectedSessionId: sessionA,
      expectedPayload: previewA.body.payload,
    },
  });
  assert.equal(sendBatch.status, 200, 'A batch send with preview reservation');
  assert.equal(sendBatch.body.delivered, false, 'Pi delivery is polled, not immediate');
  assert.equal(sendBatch.body.payload, previewA.body.payload);
  assert.deepEqual(sendBatch.body.notes.map(note => note.status), ['queued', 'queued']);

  assert.equal(await B.poll(), null, 'B cannot claim A queued delivery');
  const review = await A.poll();
  assert.ok(review, 'A polls its queued review');
  assert.equal(review.payload, previewA.body.payload);
  assert.equal(await B.poll(), null, 'B cannot claim A review while A has it pending');
  const ackByB = await B.ack(review.id, true);
  assert.equal(ackByB.status, 409, 'B cannot acknowledge A delivery');
  const ackWrongId = await A.ack('00000000-0000-4000-8000-000000000000', true);
  assert.equal(ackWrongId.status, 409, 'A cannot acknowledge unknown delivery');
  const ackA = await A.ack(review.id, true);
  assert.equal(ackA.status, 200, 'A acknowledges its delivery');
  assert.equal(await A.poll(), null, 'no duplicate delivery after ack');
  const sentNotes = browserNotes(await browserRequest(baseUrl, A, `/api/notes?reviewId=${reviewId}`));
  assert.equal(sentNotes.find(note => note.id === askAId).status, 'sent');
  assert.equal(sentNotes.find(note => note.id === changeAId).status, 'sent');

  // Reply routing stays inside the originating session.
  const respondAsk = await A.respond(askAId, 'Trim removes outer spaces.');
  assert.equal(respondAsk.status, 200, 'A answers its ask note');
  const respondChange = await A.respond(changeAId, 'Greeting fixed.');
  assert.equal(respondChange.status, 200, 'A replies to its change note');
  const answeredA = browserNotes(await browserRequest(baseUrl, A, `/api/notes?reviewId=${reviewId}`));
  const askAnswered = answeredA.find(note => note.id === askAId);
  assert.equal(askAnswered.status, 'answered');
  assert.equal(askAnswered.answer, 'Trim removes outer spaces.');
  assert.equal(askAnswered.reply, null);
  const changeAnswered = answeredA.find(note => note.id === changeAId);
  assert.equal(changeAnswered.status, 'answered');
  assert.equal(changeAnswered.reply, 'Greeting fixed.');
  assert.equal(changeAnswered.answer, null);

  const respondByB = await B.respond(changeAId, 'B hijack reply.');
  assert.equal(respondByB.status, 400, 'B cannot reply to A note');
  const respondBToOwnDraft = await B.respond(noteBId, 'Draft reply.');
  assert.equal(respondBToOwnDraft.status, 400, 'B cannot reply before delivery');
  const respondUnknown = await unknown.respond(changeAId, 'Ghost reply.');
  assert.equal(respondUnknown.status, 409, 'unavailable session cannot reply');
  const replyViaBrowser = await browserRequest(baseUrl, A, '/api/replies', {
    method: 'POST', body: { noteId: changeAId, reply: 'Browser reply.' },
  });
  assert.equal(replyViaBrowser.status, 404, 'browser reply route rejects Pi notes');
  const answerViaBrowser = await browserRequest(baseUrl, A, '/api/answers', {
    method: 'POST', body: { noteId: askAId, answer: 'Browser answer.' },
  });
  assert.equal(answerViaBrowser.status, 404, 'browser answer route rejects Pi notes');
  const afterRoutes = browserNotes(await browserRequest(baseUrl, A, `/api/notes?reviewId=${reviewId}`));
  assert.equal(afterRoutes.find(note => note.id === changeAId).reply, 'Greeting fixed.');
  assert.equal(afterRoutes.find(note => note.id === askAId).answer, 'Trim removes outer spaces.');
  const listBAfterRoutes = browserNotes(await browserRequest(baseUrl, B, `/api/notes?reviewId=${reviewId}`));
  assert.deepEqual(listBAfterRoutes.map(note => note.id), [noteBId], 'B never sees A replies');

  // Unavailable session and revoked access:
  // queue a note, then close A before polling. Closing revokes browser access,
  // cancels the queued dispatch and makes the old agent secret unusable.
  const closeNote = await createNote(A, { body: 'Deliver only if A stays connected.' });
  assert.equal(closeNote.status, 201);
  const closeId = closeNote.body.note.id;
  const previewClose = await browserRequest(baseUrl, A, '/api/notes/preview', {
    method: 'POST', body: { ids: [closeId] },
  });
  assert.equal(previewClose.status, 200);
  const sendSingle = await browserRequest(baseUrl, A, `/api/notes/${closeId}/send`, {
    method: 'POST',
    body: {
      expectedVersion: previewClose.body.versions[closeId],
      expectedSessionId: sessionA,
      expectedPayload: previewClose.body.payload,
    },
  });
  assert.equal(sendSingle.status, 200, 'single send with preview reservation queues');
  assert.equal(sendSingle.body.delivered, false);
  assert.equal(sendSingle.body.note.status, 'queued');
  assert.equal(await B.poll(), null, 'B cannot take A queued dispatch');

  const closeA = await A.close();
  assert.equal(closeA.status, 200, 'A closes its connection');
  assert.equal((await A.ping()).status, 409, 'closed A agent secret cannot ping');
  assert.equal((await A.action('poll')).status, 409, 'closed A agent secret cannot poll');
  assert.equal((await A.respond(changeAId, 'Late reply.')).status, 409, 'closed A secret cannot respond');
  assert.deepEqual(browserNotes(await browserRequest(baseUrl, A, '/api/notes?reviewId=' + reviewId)), [],
    'closed A browser token cannot list notes');
  const closedPreview = await browserRequest(baseUrl, A, '/api/notes/preview', {
    method: 'POST', body: { ids: [closeId] },
  });
  assert.equal(closedPreview.status, 404, 'closed A browser token cannot preview notes');
  const closedPatch = await browserRequest(baseUrl, A, `/api/notes/${closeId}`, {
    method: 'PATCH', body: { body: 'Revoked edit.' },
  });
  assert.equal(closedPatch.status, 404, 'closed A browser token cannot edit notes');
  const closedDelete = await browserRequest(baseUrl, A, `/api/notes/${closeId}`, { method: 'DELETE' });
  assert.equal(closedDelete.status, 404, 'closed A browser token cannot delete notes');
  const closedTurns = await browserRequest(baseUrl, A, '/api/turns');
  assert.deepEqual(closedTurns.body.turns, [], 'closed A browser token cannot list turns');
  const closedBootstrap = await browserRequest(baseUrl, A, '/api/bootstrap');
  assert.deepEqual(closedBootstrap.body.sessions, [], 'closed A browser token sees no Pi sessions');
  assert.equal((await unknown.ping()).status, 409, 'never-connected session cannot ping');
  assert.equal((await unknown.action('poll')).status, 409, 'never-connected session cannot poll');
  assert.equal((await unknown.ack(review.id, true)).status, 409, 'never-connected session cannot ack');

  // Reconnect A with a fresh secret. The cancelled delivery must not replay,
  // the note returns to draft, and the old browser token stays revoked.
  const closedA = A;
  A = createFakeBridge(baseUrl, sessionA);
  const reconnectFresh = await A.connect();
  assert.equal(reconnectFresh.status, 200);
  assert.equal(reconnectFresh.body.latest, turnA, 'reconnected A sees its earlier turn');
  assert.equal(await A.poll(), null, 'cancelled delivery is not replayed after reconnect');
  const reconnectedNotes = browserNotes(await browserRequest(baseUrl, A, `/api/notes?reviewId=${reviewId}`));
  assert.equal(reconnectedNotes.find(note => note.id === closeId).status, 'draft',
    'close cancels the queued dispatch and restores the draft');

  // The previous A agent secret and browser token remain invalid after reconnect.
  assert.equal((await A.ping()).status, 200, 'current A secret still works');
  assert.equal((await closedA.ping()).status, 409, 'old A agent secret stays invalid after reconnect');
  assert.equal((await closedA.action('poll')).status, 409, 'old A agent secret cannot poll after reconnect');
  assert.deepEqual(
    browserNotes(await browserRequest(baseUrl, closedA, `/api/notes?reviewId=${reviewId}`)),
    [],
    'old A browser token stays revoked after reconnect',
  );
  const oldAPreview = await browserRequest(baseUrl, closedA, '/api/notes/preview', {
    method: 'POST', body: { ids: [closeId] },
  });
  assert.equal(oldAPreview.status, 404, 'old A browser token cannot preview after reconnect');
  const oldABootstrap = await browserRequest(baseUrl, closedA, '/api/bootstrap');
  assert.deepEqual(oldABootstrap.body.sessions, [], 'old A browser token sees no Pi sessions');
  assert.deepEqual(
    browserNotes(await browserRequest(baseUrl, B, `/api/notes?reviewId=${reviewId}`)).map(note => note.id),
    [noteBId],
    'B still lists only its own note after A reconnect',
  );
  assert.equal(await B.poll(), null, 'B still cannot claim A notes');

  // Revoked access for B: closing removes its browser token and agent secret.
  const closeB = await B.close();
  assert.equal(closeB.status, 200, 'B closes its connection');
  assert.equal((await B.ping()).status, 409, 'closed B agent secret cannot ping');
  assert.equal((await B.action('poll')).status, 409, 'closed B agent secret cannot poll');
  assert.deepEqual(browserNotes(await browserRequest(baseUrl, B, `/api/notes?reviewId=${reviewId}`)), [],
    'closed B browser token cannot list notes');
  const closedBPreview = await browserRequest(baseUrl, B, '/api/notes/preview', {
    method: 'POST', body: { ids: [noteBId] },
  });
  assert.equal(closedBPreview.status, 404, 'closed B browser token cannot preview its note');
  const closedBSend = await browserRequest(baseUrl, B, `/api/notes/${noteBId}/send`, {
    method: 'POST', body: {},
  });
  assert.equal(closedBSend.status, 404, 'closed B browser token cannot send its note');
  const closedBTurns = await browserRequest(baseUrl, B, '/api/turns');
  assert.deepEqual(closedBTurns.body.turns, [], 'closed B browser token cannot list turns');
  const closedBBootstrap = await browserRequest(baseUrl, B, '/api/bootstrap');
  assert.deepEqual(closedBBootstrap.body.sessions, [], 'closed B browser token sees no Pi sessions');
});
