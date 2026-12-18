import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { mkdtemp, mkdir, realpath, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const run = promisify(execFile);
const cli = fileURLToPath(new URL('../bin/diff-tool.ts', import.meta.url));

test('launcher isolates worktrees, reuses concurrent launches and routes agent hooks', async t => {
  const temp = await mkdtemp(join(tmpdir(), 'diff tool '));
  const pids = new Set<number>();
  t.after(async () => {
    for (const pid of pids) process.kill(pid);
    await rm(temp, { recursive: true, force: true, maxRetries: 10 });
  });
  const env = { ...process.env, DIFF_TOOL_NO_OPEN: '1', DIFF_TOOL_URL: '', DIFF_TOOL_BROWSER_URL: '',
    DIFF_TOOL_HC_COMMAND: 'diff-tool-test-no-hc', HC_TERMINAL_ID: 't7', DIFF_TOOL_CLIENT_DIST: temp };
  await writeFile(join(temp, 'index.html'), 'review');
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
  assert.equal(await (await fetch(a)).text(), 'review');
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
