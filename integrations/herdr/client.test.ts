import assert from 'node:assert/strict';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { HerdrClient, HerdrRpcError } from './client.ts';

const fixture = fileURLToPath(new URL('./mock-hc.mjs', import.meta.url));
const makeClient = (options: { timeoutMs?: number; onNotification?: (method: string, params: unknown) => void } = {}) =>
  new HerdrClient({ command: process.execPath, args: [fixture], ...options });

test('lists and addresses stable terminals, with out-of-order JSON-RPC responses', async () => {
  const client = makeClient();
  try {
    const [terminals, one] = await Promise.all([client.listTerminals(), client.getTerminal('t1')]);
    assert.equal(terminals[0]?.address, 't1');
    assert.equal(terminals[0]?.status?.state, 'idle');
    assert.equal(one.address, 't1');
  } finally {
    client.close();
  }
});

test('sends only to the pinned terminal with an atomic idle precondition', async () => {
  const client = makeClient();
  try {
    const result = await client.sendWhenIdle('t1', 'Please explain line 10');
    assert.equal(result.turn, 4);
    await assert.rejects(client.sendWhenIdle('t2', 'hello'), (error: unknown) =>
      error instanceof HerdrRpcError && error.rpc.data?.kind === 'status_mismatch');
  } finally {
    client.close();
  }
});

test('delivers event notifications without treating them as answers', async () => {
  const notifications: unknown[] = [];
  const client = makeClient({ onNotification: (method, params) => notifications.push({ method, params }) });
  try {
    await client.call('test.notify');
    assert.deepEqual(notifications, [{ method: 'turn', params: { terminal: 't1', turn: 4 } }]);
  } finally {
    client.close();
  }
});

test('times out requests and reports unavailable hc', async () => {
  const client = makeClient({ timeoutMs: 25 });
  try {
    await assert.rejects(client.call('test.hang'), /timed out/);
  } finally {
    client.close();
  }
  const missing = new HerdrClient({ command: 'definitely-not-installed-hc' });
  try {
    await assert.rejects(missing.listTerminals(), /ENOENT|spawn/);
  } finally {
    missing.close();
  }
});
