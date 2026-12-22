import assert from 'node:assert/strict';
import { execFileSync, spawn, type ChildProcess } from 'node:child_process';
import { channel } from 'node:diagnostics_channel';
import { createInterface } from 'node:readline';
import { mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { EventEmitter, once } from 'node:events';
import { repoId, serviceProof } from '../shared/ssh-proof.ts';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { test } from 'node:test';
import { assertHost, watchHost } from './remote.ts';
import { launch, runningServer } from './launch.ts';
import { remoteReview, setupSsh, setupWsl, wslArgs, wslReview } from './ssh-setup.ts';

const unix = { skip: process.platform === 'win32' };

test('WSL installer keeps distro names separate from its fixed script', () => {
  assert.deepEqual(wslArgs('', 'probe'), ['--exec', 'sh', '-c', 'probe']);
  assert.deepEqual(wslArgs('Ubuntu 24.04', 'probe'), ['--distribution', 'Ubuntu 24.04', '--exec', 'sh', '-c', 'probe']);
  for (const invalid of ['--help', 'a;echo', 'a\nb']) assert.throws(() => wslArgs(invalid, 'probe'));
});

test('SSH install probes in batch mode and sends the package only to the installer', async () => {
  const bytes = Buffer.from('local archive fixture');
  const calls: { program: string; args: string[]; input?: Buffer }[] = [];
  await setupSsh('fixture-host', false, (program, args, input) => {
    calls.push({ program, args, input });
    return calls.length === 1 ? 'ready' : '';
  }, () => bytes);
  assert.equal(calls.length, 2);
  for (const call of calls) {
    assert.equal(call.program, 'ssh');
    assert.deepEqual(call.args.slice(0, 4), ['-T', '-o', 'BatchMode=yes', 'fixture-host']);
  }
  assert.match(calls[0].args[4], /npm --version/);
  assert.equal(calls[0].input, undefined);
  assert.match(calls[1].args[4], /tar -xzf -/);
  assert.equal(calls[1].input, bytes);
});

const windows = { skip: process.platform !== 'win32' };

test('WSL setup stops before installation on probe failure and can retry', windows, () => {
  const bytes = Buffer.from('local archive fixture');
  let ready = false;
  const scripts: string[] = [];
  const run = (program: string, args: string[], input?: Buffer) => {
    assert.equal(program, 'wsl.exe');
    assert.deepEqual(args.slice(0, 5), ['--distribution', 'Test Distro', '--exec', 'sh', '-c']);
    scripts.push(args[5]);
    if (args[5].includes('npm --version')) {
      assert.equal(input, undefined);
      return ready ? 'ready' : 'Linux x86_64';
    }
    assert.equal(input, bytes);
    return '';
  };
  assert.throws(() => setupWsl('Test Distro', run, () => assert.fail('packaged before probe succeeded')), /Node.js/);
  assert.equal(scripts.length, 1);
  ready = true;
  setupWsl('Test Distro', run, () => bytes);
  assert.equal(scripts.length, 3);
  assert.match(scripts[2], /tar -xzf -/);
  assert.match(scripts[2], /writeFileSync\("\.authenticated",.*randomUUID\(\)/);
});

test('WSL review passes the Linux path separately and hands a private loopback link to Windows', windows, () => {
  const testUrl = 'http://127.0.0.1:40000/?source=worktree&token=synthetic';
  let opened = false;
  wslReview('/home/test/repo space;literal', 'Test Distro', url => {
    assert.equal(url.href, testUrl);
    opened = true;
  }, (program, args) => {
    assert.equal(program, 'wsl.exe');
    assert.deepEqual(args.slice(0, 7), ['--distribution', 'Test Distro', '--cd', '/home/test/repo space;literal', '--exec', 'sh', '-c']);
    assert.match(args[7], /DIFF_TOOL_SSH_DIRECT=1/);
    assert.match(args[7], /open all --no-open/);
    return testUrl;
  });
  assert.ok(opened);
  assert.throws(() => wslReview('/repo', '', () => assert.fail('opened non-loopback link'), () => 'http://example.invalid/?token=synthetic'), /loopback/);
});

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
  const base = join(home, '.local/share/diff-tool');
  await mkdir(base, { recursive: true, mode: 0o700 });
  const repoPath = execFileSync('git', ['-C', home, 'rev-parse', '--show-toplevel'], { encoding: 'utf8' }).trim();
  await writeFile(join(base, `${repoId(repoPath)}.session`), '{broken');
  const url = run('1');
  const token = url.searchParams.get('token');
  assert.ok(token);
  const health = await fetch(`${url.origin}/api/health`, { headers: { 'x-diff-tool-token': token } });
  assert.equal(health.status, 200);
  const { pid, repo } = await health.json() as { pid: number; repo: string };
  t.after(() => { process.kill(pid); });
  assert.equal(url.searchParams.get('sshRepo'), repoId(repo));
  const challenge = 'a'.repeat(64);
  const proof = await fetch(`${url.origin}/api/health`, { method: 'HEAD', headers: { 'x-diff-tool-challenge': challenge } });
  assert.equal(proof.status, 204);
  assert.equal(proof.headers.get('x-diff-tool-proof'), serviceProof(token, repoId(repo), challenge));
  assert.equal((await fetch(`${url.origin}/api/health`, { headers: { 'x-diff-tool-challenge': challenge } })).status, 403);
  assert.equal((await fetch(`${url.origin}/api/bootstrap`)).status, 403);
  assert.equal((await fetch(`${url.origin}/api/notes`, { method: 'POST' })).status, 403);
  const printed = run('');
  assert.equal(printed.origin, url.origin);
  assert.equal(printed.searchParams.has('token'), false);
  assert.equal(printed.searchParams.has('sshRepo'), false);
});

test('a stale managed session never sends its service token to a replacement server', unix, async t => {
  const home = await mkdtemp('/tmp/dt-');
  const old = { HOME: process.env.HOME, SSH_CONNECTION: process.env.SSH_CONNECTION };
  Object.assign(process.env, { HOME: home, SSH_CONNECTION: 'test' });
  t.after(async () => {
    for (const [name, value] of Object.entries(old)) {
      if (value === undefined) delete process.env[name];
      else process.env[name] = value;
    }
    await rm(home, { recursive: true, force: true });
  });
  const dir = join(home, '.local/share/diff-tool');
  await mkdir(dir, { recursive: true, mode: 0o700 });
  const token = 'a'.repeat(64);
  const requests: string[] = [];
  const fake = createServer((req, res) => {
    requests.push(JSON.stringify(req.headers));
    res.end(JSON.stringify({ ok: true, pi: 1, repo: home }));
  });
  fake.listen(0, '127.0.0.1');
  await once(fake, 'listening');
  t.after(() => fake.close());
  const address = fake.address();
  assert.ok(address && typeof address === 'object');
  const session = join(dir, `${repoId(home)}.session`);
  for (const invalid of ['{', 'null', '42']) {
    await writeFile(session, invalid);
    assert.equal(await runningServer({ repo: home, state: home }), undefined);
  }
  await writeFile(session, JSON.stringify({ token, port: address.port }));
  assert.equal(await runningServer({ repo: home, state: home }), undefined);
  assert.equal(requests.length, 1);
  assert.ok(!requests[0].includes(token));

  // A directory in place of the record forces the atomic rename to fail.
  await rm(session);
  await mkdir(session);
  execFileSync('git', ['init', '-q', home]);
  const children = channel('child_process');
  const started: ChildProcess[] = [];
  const capture = (event: unknown) => started.push((event as { process: ChildProcess }).process);
  children.subscribe(capture);
  try {
    await assert.rejects(launch({ repo: home, state: join(home, '.git/diff-tool') }), /rename/);
    assert.equal(started.length, 1);
    assert.ok(started[0].killed);
    assert.deepEqual(await readdir(dir), [`${repoId(home)}.session`]);
  } finally {
    children.unsubscribe(capture);
    for (const child of started) if (!child.killed) child.kill();
  }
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

test('SSH rejects external and unpinned links before starting a forward', async () => {
  for (const link of ['http://example.org:4567/?source=worktree', 'http://127.0.0.1:4567/?source=worktree&token=old']) {
    await assert.rejects(watchHost('dev', () => assert.fail(), link), /Could not forward/);
  }
});

for (const mode of ['direct', 'watch']) test(`${mode} restores the same native origin and never sends secrets to a reused port`, { ...unix, timeout: 15000 }, async t => {
  const temp = await mkdtemp(join(tmpdir(), 'diff-ssh-'));
  const old = process.env.PATH;
  process.env.PATH = `${temp}:${old}`;
  t.after(async () => { process.env.PATH = old; await rm(temp, { recursive: true, force: true }); });
  const token = 'b'.repeat(64);
  const repo = repoId('/repo');
  let identity = repo;
  let key = token;
  const received: string[] = [];
  const service = createServer((req, res) => {
    received.push(JSON.stringify(req.headers));
    const challenge = req.headers['x-diff-tool-challenge'];
    if (req.method === 'HEAD' && req.url === '/api/health' && typeof challenge === 'string') {
      res.writeHead(204, { 'x-diff-tool-proof': serviceProof(key, identity, challenge) }).end();
    } else {
      res.setHeader('Connection', 'close');
      res.end(req.headers['x-diff-tool-token'] === token && req.headers['x-diff-tool-review'] === 'private' ? 'verified' : 'denied');
    }
  });
  service.listen(0, '127.0.0.1');
  await once(service, 'listening');
  t.after(() => { service.closeAllConnections(); service.close(); });
  const address = service.address();
  assert.ok(address && typeof address === 'object');
  const link = `http://127.0.0.1:${address.port}/?source=turn&turnId=42&token=${token}&sshRepo=${repo}#review=private`;
  await writeFile(join(temp, 'link'), link);
  await writeFile(join(temp, 'ssh'), `#!/usr/bin/env node
const net = require('node:net');
const fs = require('node:fs');
const args = process.argv.slice(2);
fs.appendFileSync(__dirname + '/args', args.join(' ') + '\\n');
if (!args.includes('-L')) {
  console.log('ready');
  console.log(fs.readFileSync(__dirname + '/link', 'utf8'));
  fs.watchFile(__dirname + '/replacement', { interval: 30 }, stat => {
    if (stat.size) console.log(fs.readFileSync(__dirname + '/replacement', 'utf8'));
  });
  process.stdin.resume();
} else {
  const [local, port, remote, target] = args[args.indexOf('-L') + 1].split(':');
  if (local !== '127.0.0.1' || remote !== local) process.exit(1);
  fs.appendFileSync(__dirname + '/pids', process.pid + '\\n');
  net.createServer(client => {
    const upstream = net.connect(Number(target), remote);
    upstream.on('error', () => client.destroy());
    client.on('error', () => upstream.destroy());
    client.pipe(upstream).pipe(client);
  }).listen(Number(port), local);
}`, { mode: 0o700 });
  const opened: URL[] = [];
  const events = new EventEmitter();
  const ready = once(events, 'ready');
  const logs: string[] = [];
  t.mock.method(console, 'log', (line: string) => logs.push(line));
  t.mock.method(console, 'error', (line: string) => { logs.push(line); if (line.includes('forward lost')) events.emit('lost'); });
  if (mode === 'direct') {
    identity = repoId('/wrong');
    await assert.rejects(watchHost('dev', () => assert.fail(), link), /Could not forward/);
    assert.ok(received.every(headers => !headers.includes(token)));
    identity = repo;
    await rm(join(temp, 'pids'));
  }
  const watching = watchHost('dev', url => { opened.push(url); events.emit('ready'); }, mode === 'direct' ? link : undefined);
  t.after(async () => { process.emit('SIGINT'); await watching; });
  await Promise.race([ready, watching.then(() => assert.fail('watch exited'))]);
  const [url] = opened;
  assert.equal(url.hash, '#review=private');
  assert.equal(url.searchParams.get('turnId'), '42');
  assert.equal(url.searchParams.has('sshRepo'), false);
  const request = async () => (await fetch(`${url.origin}/api/bootstrap`, {
    headers: { 'x-diff-tool-token': token, 'x-diff-tool-review': 'private', connection: 'close' }, signal: AbortSignal.timeout(3000),
  })).text();
  assert.equal(await request(), 'verified');
  const pids = async () => (await readFile(join(temp, 'pids'), 'utf8')).trim().split('\n').map(Number);
  async function dropForward() {
    const lost = once(events, 'lost');
    process.kill((await pids()).at(-1)!);
    await lost;
  }
  await dropForward();
  assert.deepEqual(await Promise.all([request(), request()]), ['verified', 'verified']);
  assert.equal((await pids()).length, 2);
  received.length = 0;
  identity = repoId('/wrong');
  await assert.rejects(request(), /fetch failed/);
  identity = repo;
  key = 'c'.repeat(64);
  if (mode === 'direct') await dropForward();
  await assert.rejects(request(), /fetch failed/);
  assert.equal(received.length, 2);
  const transcript = [...received, ...logs, await readFile(join(temp, 'args'), 'utf8')].join('\n');
  assert.ok(!transcript.includes(token) && !transcript.includes('private'));
  assert.equal(opened.length, 1);
  if (mode === 'watch') {
    const previous = (await pids()).at(-1)!;
    const next = once(events, 'ready');
    await writeFile(join(temp, 'replacement'), link.replace(token, key));
    await next;
    assert.notEqual(opened[1].origin, url.origin);
    await assert.rejects(request(), /fetch failed/);
    await t.waitFor(() => assert.throws(() => process.kill(previous, 0), { code: 'ESRCH' }));
  }
  process.emit('SIGTERM');
  await watching;
  await assert.rejects(request(), /fetch failed/);
});
