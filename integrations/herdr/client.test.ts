import assert from 'node:assert/strict';
import { copyFile, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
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

test('runs the mock connector through Node from a path with spaces', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'diff-tool herdr client spaces-'));
  t.after(async () => { await rm(dir, { recursive: true, force: true, maxRetries: 10 }); });
  const path = join(dir, 'mock hc.mjs');
  await copyFile(fixture, path);
  const client = new HerdrClient({ command: process.execPath, args: [path] });
  try {
    const terminals = await client.listTerminals();
    assert.equal(terminals[0]?.address, 't1');
    assert.equal(terminals[0]?.status?.state, 'idle');
  } finally {
    client.close();
  }
});

async function writeFixture(t: test.TestContext, source: string): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), 'diff-tool herdr client test-'));
  t.after(async () => { await rm(dir, { recursive: true, force: true, maxRetries: 10 }); });
  const path = join(dir, 'fixture.mjs');
  await writeFile(path, source, 'utf8');
  return path;
}

test('rejects empty send pins and calls after close without spawning hc', async () => {
  const client = new HerdrClient({ command: 'definitely-not-installed-hc' });
  try {
    await assert.rejects(client.sendWhenIdle('', 'hello'), /terminal ID/);
    await assert.rejects(client.sendWhenIdle('   ', 'hello'), /terminal ID/);
    await assert.rejects(client.sendWhenIdle('t1', '   '), /empty message/);
  } finally {
    client.close();
  }
  await assert.rejects(client.call('terminal.list'), /closed/);
});

test('rejects malformed terminal results without resolving callers', async t => {
  const fixture = await writeFixture(t, `#!/usr/bin/env node
import { createInterface } from 'node:readline';
const lines = createInterface({ input: process.stdin });
function reply(id, result) {
  process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, result }) + '\\n');
}
lines.on('line', (line) => {
  const request = JSON.parse(line);
  if (request.method === 'terminal.list') reply(request.id, { terminals: 'not-an-array' });
  else if (request.method === 'terminal.get') reply(request.id, { address: 42 });
  else if (request.method === 'terminal.send') reply(request.id, { turn: 'four' });
  else reply(request.id, {});
});
`);
  const client = new HerdrClient({ command: process.execPath, args: [fixture] });
  try {
    await assert.rejects(client.listTerminals(), /invalid terminal.list result/);
    await assert.rejects(client.getTerminal('t1'), /invalid terminal.get result/);
    await assert.rejects(client.sendWhenIdle('t1', 'hello'), /invalid terminal.send result/);
  } finally {
    client.close();
  }
});

test('rejects a pending call on child exit and reconnects with a fresh process', async t => {
  const fixture = await writeFixture(t, `#!/usr/bin/env node
import { createInterface } from 'node:readline';
const lines = createInterface({ input: process.stdin });
lines.on('line', (line) => {
  const request = JSON.parse(line);
  if (request.method === 'test.crash') process.exit(1);
  if (request.method === 'test.pid') {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: request.id, result: { pid: process.pid } }) + '\\n');
  }
});
`);
  const client = new HerdrClient({ command: process.execPath, args: [fixture] });
  try {
    const before = await client.call<{ pid: number }>('test.pid');
    await assert.rejects(client.call('test.crash'), /Herdr connection exited/);
    const after = await client.call<{ pid: number }>('test.pid');
    assert.notEqual(after.pid, before.pid);
  } finally {
    client.close();
  }
});
