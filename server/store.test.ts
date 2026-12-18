import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { openStore } from './store.js';

async function repoFixture(): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), 'diff-tool-store-test-'));
  execFileSync('git', ['init', '-b', 'main'], { cwd: dir });
  return dir;
}

test('queued batch persists across restarts and can be cancelled without sending', async () => {
  const dir = await repoFixture();
  try {
    let store = await openStore(dir);
    const first = store.createNote({ reviewId: 'review-1', mode: 'ask', body: 'Why?', anchor: { path: 'src/a.ts', newLine: 4 }, sessionId: 'terminal-1' });
    const second = store.createNote({ reviewId: 'review-1', mode: 'change', body: 'Rename this', anchor: { path: 'src/a.ts', newLine: 5 }, sessionId: 'terminal-1' });
    const dispatch = store.enqueueDispatch([first, second], 'terminal-1', 'prompt');
    assert.equal(store.getNote(first.id)?.status, 'queued');
    store.close();

    store = await openStore(dir);
    assert.deepEqual(store.listQueuedDispatches().map(d => d.id), [dispatch.id]);
    assert.equal(store.findQueuedDispatchForNote(second.id)?.id, dispatch.id);
    assert.equal(store.finishDispatch(dispatch.id, 'cancelled')?.status, 'cancelled');
    assert.deepEqual([store.getNote(first.id)?.status, store.getNote(second.id)?.status], ['draft', 'draft']);
    assert.equal(store.claimDispatch(dispatch.id), false);
    assert.equal(store.finishDispatch(dispatch.id, 'sent'), null);
    store.close();
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test('interrupted in-flight delivery is not replayed on restart', async () => {
  const dir = await repoFixture();
  try {
    let store = await openStore(dir);
    const note = store.createNote({ reviewId: 'review-1', mode: 'change', body: 'Fix this', anchor: { path: 'src/a.ts', newLine: 4 }, sessionId: 'terminal-1' });
    const dispatch = store.enqueueDispatch([note], 'terminal-1', 'prompt');
    assert.equal(store.claimDispatch(dispatch.id), true);
    store.close();

    store = await openStore(dir);
    assert.deepEqual(store.listQueuedDispatches(), []);
    assert.equal(store.getDispatch(dispatch.id)?.status, 'failed');
    assert.match(store.getDispatch(dispatch.id)?.error || '', /interrupted/);
    assert.equal(store.getNote(note.id)?.status, 'error');
    assert.equal(store.finishDispatch(dispatch.id, 'sent'), null);
    store.close();
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test('claimed delivery updates every note once and rejects duplicate terminal transitions', async () => {
  const dir = await repoFixture();
  try {
    const store = await openStore(dir);
    const note = store.createNote({ reviewId: 'review-1', mode: 'ask', body: 'Why?', anchor: { path: 'src/a.ts', newLine: 4 }, sessionId: 'terminal-1' });
    const dispatch = store.enqueueDispatch([note], 'terminal-1', 'prompt');
    assert.equal(store.claimDispatch(dispatch.id), true);
    assert.equal(store.claimDispatch(dispatch.id), false);
    assert.equal(store.finishDispatch(dispatch.id, 'sent')?.status, 'sent');
    assert.equal(store.getNote(note.id)?.status, 'sent');
    assert.equal(store.finishDispatch(dispatch.id, 'cancelled'), null);
    assert.equal(store.getNote(note.id)?.status, 'sent');
    store.close();
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});
