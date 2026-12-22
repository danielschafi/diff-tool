import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createServer } from 'node:http';
import { once } from 'node:events';
import { mkdtemp, mkdir, readFile, realpath, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { PreviousInstall, probeManagedServer } from '../bin/launch.ts';
import { repoId, serviceProof } from '../shared/ssh-proof.ts';
import { installGeneration } from '../shared/install-generation.ts';

const run = promisify(execFile);
const cli = fileURLToPath(new URL('../bin/diff-tool.ts', import.meta.url));

test('native opt-in sends the private review only through stdin', { skip: process.platform === 'win32' }, async t => {
  const dir = await mkdtemp(join(tmpdir(), 'diff-tool-native-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const executable = join(dir, 'fake-native');
  const output = join(dir, 'received');
  await writeFile(executable, `#!/bin/sh\nprintf '%s\\n' "$@" > "$OUTPUT"\nif env | grep -i '^DIFF_TOOL_' | grep -qviE '^DIFF_TOOL_SETUP_(NODE|CLI)='; then echo leaked >> "$OUTPUT"; fi\ncat >> "$OUTPUT"\n`, { mode: 0o700 });
  const launcher = new URL('../bin/launch.ts', import.meta.url).href;
  const script = `import {openBrowser} from ${JSON.stringify(launcher)}; openBrowser(new URL('http://127.0.0.1:3000/?session=pi:a#review=' + 'private'));`;
  const env = { PATH: process.env.PATH, DIFF_TOOL_TOKEN: 'test-only', DIFF_TOOL_BROWSER_URL: 'http://localhost/#review=test-only', OUTPUT: output };
  const invoke = (bin: string) => run(process.execPath, ['--import', 'tsx', '--input-type=module', '-e', script], {
    env: { ...env, DIFF_TOOL_NATIVE_BIN: bin },
  });
  const result = await invoke(executable);
  assert.equal(result.stdout + result.stderr, '');
  for (let i = 0; i < 50; i++) {
    if ((await readFile(output, 'utf8').catch(() => '')).endsWith('private')) break;
    await new Promise(resolve => setTimeout(resolve, 20));
  }
  assert.equal(await readFile(output, 'utf8'), '--review-stdin\nhttp://127.0.0.1:3000/?session=pi:a#review=private');
  const missing = await invoke(join(dir, 'missing'));
  assert.match(missing.stderr, /Native app unavailable/);
  assert.doesNotMatch(missing.stdout + missing.stderr, /private/);
});

test('a replaced package rejects the old managed listener and accepts the new one', async t => {
  const temp = await mkdtemp(join(tmpdir(), 'diff-tool-managed-generation-'));
  t.after(() => rm(temp, { recursive: true, force: true }));
  const marker = join(temp, '.authenticated');
  const old = '11111111-1111-4111-8111-111111111111';
  const next = '22222222-2222-4222-8222-222222222222';
  await writeFile(marker, ''); // Legacy packages created an empty marker.
  assert.equal(installGeneration(marker), undefined);
  await writeFile(marker, old);
  let runningGeneration: string | undefined = old;
  const token = 'synthetic-test-token';
  const service = createServer((req, res) => {
    const challenge = req.headers['x-diff-tool-challenge'];
    if (req.method !== 'HEAD' || req.url !== '/api/health' || req.headers['x-diff-tool-token'] || typeof challenge !== 'string') {
      res.writeHead(403).end();
      return;
    }
    if (runningGeneration) res.setHeader('x-diff-tool-generation', runningGeneration);
    res.setHeader('x-diff-tool-proof', serviceProof(token, repoId(temp), challenge));
    res.writeHead(204).end();
  }).listen(0, '127.0.0.1');
  t.after(() => { service.close(); });
  await once(service, 'listening');
  const origin = `http://127.0.0.1:${(service.address() as { port: number }).port}`;
  const probe = () => probeManagedServer(origin, temp, token, installGeneration(marker));
  assert.equal(await probe(), true);
  await writeFile(marker, next);
  await assert.rejects(probe, e => e instanceof PreviousInstall && e.retiresAutomatically);
  runningGeneration = undefined;
  await assert.rejects(probe, e => e instanceof PreviousInstall && !e.retiresAutomatically);
  runningGeneration = next;
  assert.equal(await probe(), true);
});

test('launcher isolates worktrees, reuses concurrent launches and routes agent hooks', async t => {
  const temp = await mkdtemp(join(tmpdir(), 'diff tool '));
  const pids = new Set<number>();
  t.after(async () => {
    for (const pid of pids) process.kill(pid);
    await rm(temp, { recursive: true, force: true, maxRetries: 10 });
  });
  const env = { ...process.env, DIFF_TOOL_NO_OPEN: '1', DIFF_TOOL_URL: '', DIFF_TOOL_BROWSER_URL: '',
    DIFF_TOOL_HC_COMMAND: 'diff-tool-test-no-hc', HC_TERMINAL_ID: 't7' };
  const hook = async (cwd: string, ...args: string[]) =>
    (await run(process.execPath, [cli, ...args], { cwd, env })).stdout.trim();
  const open = async (cwd: string, ...args: string[]) => {
    const url = new URL(await hook(cwd, ...args));
    assert.equal(url.hostname, '127.0.0.1');
    const health = await (await fetch(new URL('/api/health', url))).json() as { repo: string; pid: number };
    assert.equal(await realpath(health.repo), await realpath(cwd));
    pids.add(health.pid);
    return url;
  };
  const repo = join(temp, 'first');
  const other = join(temp, 'second');
  await run('git', ['init', '-q', repo]);
  await run('git', ['-C', repo, '-c', 'user.name=Test', '-c', 'user.email=test@example.com',
    'commit', '--allow-empty', '-qm', 'Base']);
  await run('git', ['-C', repo, 'worktree', 'add', '-q', '--detach', other]);
  const [a, b] = await Promise.all([open(repo), open(repo, 'branch')]);
  assert.equal(a.origin, b.origin);
  assert.equal(a.searchParams.get('session'), 't7');
  assert.equal(a.searchParams.get('source'), 'worktree');
  assert.equal(b.searchParams.get('source'), 'branch');
  assert.equal(((await (await fetch(new URL('/api/health', a))).json()) as { ok: boolean }).ok, true);
  const nested = join(repo, 'nested');
  await mkdir(nested);
  const id = await hook(nested, 'turn', 'start');
  await writeFile(join(repo, 'file.txt'), 'changed');
  await hook(repo, 'turn', 'ready', id);
  assert.equal((await open(repo)).searchParams.get('turnId'), id);
  assert.equal((await open(repo, 'all')).searchParams.get('source'), 'worktree');
  const second = await open(other, 'open', 'feature/test');
  assert.notEqual(second.origin, a.origin);
  assert.deepEqual(await (await fetch(new URL('/api/turns', second))).json(), { turns: [] });
  assert.equal(second.searchParams.get('base'), 'feature/test');
});
