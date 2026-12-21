import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { createInterface } from 'node:readline';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { test } from 'node:test';
import { assertHost, watchHost } from './remote.ts';
import { remoteReview } from './ssh-setup.ts';

const unix = { skip: process.platform === 'win32' };

test('SSH rejects options, shell commands and missing hosts', () => {
  for (const host of ['', '-oProxyCommand=foo', 'alias;echo', 'alias\n', 'a b']) assert.throws(() => assertHost(host));
  assertHost('user@my-dev.example.com');
});

test('a second listener cannot replace a live review socket', { ...unix, timeout: 10000 }, async t => {
  const home = await mkdtemp('/tmp/dt-');
  const env = { ...process.env, HOME: home };
  const args = ['bin/diff-tool.ts', 'listen'];
  const listener = spawn(process.execPath, args, { env });
  t.after(async () => { listener.kill(); await rm(home, { recursive: true, force: true }); });
  const lines = createInterface({ input: listener.stdout })[Symbol.asyncIterator]();
  assert.equal((await lines.next()).value, 'ready');
  assert.throws(() => execFileSync(process.execPath, args, { env, stdio: 'pipe', timeout: 3000 }), /already watching/);
  const url = 'http://127.0.0.1:4567/?source=branch#review=private';
  execFileSync(process.execPath, ['--input-type=module', '-e', `import { notifyDesktop } from './bin/remote.ts'; notifyDesktop(new URL('${url}'))`], { env });
  assert.equal((await lines.next()).value, url);
  listener.stdin.end();
});

test('managed SSH reviews protect reads and writes and reuse the private service', unix, async t => {
  const home = await mkdtemp('/tmp/dt-');
  const env = { ...process.env, HOME: home, SSH_CONNECTION: 'test', DIFF_TOOL_URL: '', DIFF_TOOL_BROWSER_URL: '' };
  t.after(() => rm(home, { recursive: true, force: true }));
  execFileSync('git', ['init', '-q', home]);
  const cli = join(process.cwd(), 'bin/diff-tool.ts');
  const run = (direct: string) => new URL(execFileSync(process.execPath, [cli, 'all', '--no-open'], {
    cwd: home, env: { ...env, DIFF_TOOL_SSH_DIRECT: direct }, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'],
  }).trim());
  const url = run('1');
  const token = url.searchParams.get('token');
  assert.ok(token);
  const health = await fetch(`${url.origin}/api/health`, { headers: { 'x-diff-tool-token': token } });
  assert.equal(health.status, 200);
  const { pid } = await health.json() as { pid: number };
  t.after(() => { process.kill(pid); });
  assert.equal((await fetch(`${url.origin}/api/bootstrap`)).status, 403);
  assert.equal((await fetch(`${url.origin}/api/notes`, { method: 'POST' })).status, 403);
  const printed = run('');
  assert.equal(printed.origin, url.origin);
  assert.equal(printed.searchParams.has('token'), false);
});

test('remote paths and refs pass as data, not shell commands', unix, async t => {
  const home = await mkdtemp(join(tmpdir(), 'diff remote '));
  t.after(() => rm(home, { recursive: true, force: true }));
  const old = { HOME: process.env.HOME, PATH: process.env.PATH };
  process.env.HOME = home;
  process.env.PATH = `${home}:${old.PATH}`;
  t.after(() => { Object.assign(process.env, old); });
  const repo = join(home, "repo ' $(false)");
  await mkdir(repo);
  await mkdir(join(home, '.local/share/diff-tool'), { recursive: true });
  await writeFile(join(home, 'ssh'), '#!/bin/sh\nshift 4\nexec sh -c "$1"\n', { mode: 0o700 });
  await writeFile(join(home, '.local/share/diff-tool/run'), '#!/bin/sh\nprintf "%s\\n" "$@"\n', { mode: 0o700 });
  assert.equal(remoteReview('host', repo, "my'$(false)"), "open\nmy'$(false)\n--no-open");
});

test('direct SSH opens only a healthy loopback tunnel and keeps the private fragment', unix, async t => {
  const temp = await mkdtemp(join(tmpdir(), 'diff-ssh-'));
  t.after(() => rm(temp, { recursive: true, force: true }));
  const old = process.env.PATH;
  process.env.PATH = `${temp}:${old}`;
  t.after(() => { process.env.PATH = old; });
  await writeFile(join(temp, 'ssh'), `#!/usr/bin/env node
const args = process.argv.slice(2);
const rule = args[args.indexOf('-L') + 1];
if (!/^127\\.0\\.0\\.1:\\d+:127\\.0\\.0\\.1:4567$/.test(rule) || args.join(' ').includes('secret')) process.exit(1);
const server = require('node:http').createServer((req, res) => {
  res.end(JSON.stringify({ok: req.url === '/api/health' && req.headers['x-diff-tool-token'] === 'secret-service', pi: 1}));
  setTimeout(() => server.close(), 100);
});
server.listen(Number(rule.split(':')[1]), '127.0.0.1');
setTimeout(() => process.exit(1), 5000).unref();`, { mode: 0o700 });
  const opened: URL[] = [];
  await watchHost('dev', url => opened.push(url), 'http://127.0.0.1:4567/?source=worktree&token=secret-service#review=secret');
  assert.equal(opened.length, 1);
  assert.equal(opened[0].hash, '#review=secret');
  assert.equal(opened[0].hostname, '127.0.0.1');
  await assert.rejects(watchHost('dev', () => assert.fail(), 'http://example.org:4567/?source=worktree'), /Could not forward/);
});
